//! Lua functions as WGSL (`wgsl` feature). Run with `--features wgsl`.
//!
//! Good WGSL can still say something else than the Lua did, so nearly every test here
//! runs both, the shader in `eval`'s interpreter, and compares.
#![cfg(feature = "wgsl")]

#[path = "wgsl/eval.rs"]
mod eval;

use eval::T;
use silt_lua::{
    error::SiltError,
    wgsl::{compile, Options, Shader, Ty, WgslError},
    Compiler, ExVal, Lua, Value,
};

/// The host's side of the module: a picture that is a formula, and a clock.
const HOST: &str = "struct U { v: array<vec4<f32>, 64> };
@group(0) @binding(0) var<uniform> u: U;
fn pic(p: vec2<f32>) -> vec3<f32> { return vec3<f32>(p.x, p.y * 2.0, p.x + p.y); }
fn pic_xy(x: f32, y: f32) -> vec3<f32> { return pic(vec2<f32>(x, y)); }
fn now() -> f32 { return 1.5; }
";
/// The same for Lua, once `f` has been compiled.
const HOST_LUA: &str = "function pic(x, y)
    local p = x if y then p = vec2(x, y) end
    return vec3(p.x, p.y * 2, p.x + p.y)
end
function now() return 1.5 end
function flr(x) return math.floor(x) end";

fn opts() -> Options {
    Options::new()
        .param(Ty::Vec(2))
        .param_function("pic")
        .param(Ty::Vec(2))
        .function("pic", &[Ty::Vec(2)], Ty::Vec(3), "pic")
        .function("pic", &[Ty::Num, Ty::Num], Ty::Vec(3), "pic_xy")
        .function("now", &[], Ty::Num, "now")
        .function("flr", &[Ty::Num], Ty::Num, "floor")
        .returns(Ty::Vec(3))
        .inputs("u.v")
}

struct Made {
    lua: Lua,
    compiler: Compiler,
    shader: Shader,
}

impl Made {
    fn read(&mut self) -> Option<Vec<[f32; 4]>> {
        let mut got = None;
        let _: Result<(), SiltError> = self.lua.enter(|vm, _| {
            let f = vm.globals.borrow().get_str("f").copied().unwrap();
            got = self.shader.read(vm, &f);
            Ok(())
        });
        got
    }
    fn lua(&mut self, src: &str) -> ExVal {
        self.lua.run(Some("t"), src, &mut self.compiler).unwrap_or_else(|e| panic!("{src}\n{e:?}"))
    }
    fn ready(&mut self) -> eval::Shader {
        let mut all = self.read().expect("up to date");
        all.resize(64, [0.; 4]);
        let all = all.iter().map(|v| T::L(v.iter().map(|f| T::F(*f)).collect())).collect();
        eval::Shader::new(&format!("{HOST}{}", self.shader.code), T::L(vec![T::L(all)]))
    }
}

/// Run `src`, which defines a global `f`, and compile that.
fn make_with(src: &str, opts: &Options) -> Result<Made, WgslError> {
    let mut lua = Lua::new_with_standard();
    let mut compiler = Compiler::new();
    lua.run(Some("t"), src, &mut compiler).unwrap_or_else(|e| panic!("{src}\n{e:?}"));
    let mut got = None;
    let _: Result<(), SiltError> = lua.enter(|vm, _| {
        let f: Value = vm.globals.borrow().get_str("f").copied().unwrap();
        got = Some(compile(vm, &f, opts));
        Ok(())
    });
    got.unwrap().map(|shader| Made { lua, compiler, shader })
}

fn make(src: &str) -> Result<Made, WgslError> {
    make_with(src, &opts())
}

fn vec2(x: f64, y: f64) -> T {
    T::L(vec![T::F(x as f32), T::F(y as f32)])
}

/// The shader and Lua, over a grid of places.
fn same(src: &str) {
    close(src, 0.002);
}

fn close(src: &str, by: f32) {
    let mut m = make(src).unwrap_or_else(|e| panic!("{src}\n{e}"));
    let mut shader = m.ready();
    m.lua(HOST_LUA);
    for i in 0..36 {
        let (x, y) = ((i % 6) as f64 / 6. + 0.0625, (i / 6) as f64 / 6. + 0.0625);
        let got = shader.run("lua_main", vec![vec2(x, y), vec2(8., 8.)]).floats();
        let want = m.lua(&format!(
            "local a, b, c = f(vec2({x}, {y}), pic, vec2(8, 8))
             if type(a) == 'vec3' then return a end
             if type(a) == 'vec4' then return vec3(a.x, a.y, a.z) end
             if b == nil then b, c = a, a end
             return vec3(a, b, c)"
        ));
        let ExVal::Vec3(want) = want else { panic!("{src}\n{want:?}") };
        for (g, w) in got.iter().zip(want.0.to_array()) {
            assert!(
                (g - w).abs() <= by * w.abs().max(1.),
                "{src}\nat {x}, {y}: shader {got:?}, lua {want:?}\n{}",
                m.shader.code
            );
        }
    }
}

fn body(b: &str) -> String {
    format!(
        "amt = 0.75 on = true tint = vec3(0, 2.5, 0)
         function tri(x) local f = x % 1 if f < .5 then return f * 2 end return 2 - f * 2 end
         function f(p, pic, size) {b} end"
    )
}

#[test]
fn it_says_what_lua_says() {
    for b in [
        "return pic(p)",
        "return 1",
        "return p.x, p.y, 0",
        "return vec4(p.x, 1, 0, 1)",
        "return pic(p.x, 1 - p.y) * 0.5 + vec3(0.1, 0, 0)",
        "local a, b = 1, 2.5 a, b = b, a a += p.x return a - b",
        "local c = 1 if p.x > 0.5 and p.y < 2 then c = 2 elseif p.x < 0.1 then c = 3 else local d = 5 c = d end return c",
        "local s = 0 for i = 1, 4 do local k = i * 2 if k > 3 then break end s = s + k end return s",
        "local s = 0 for x = -2, 2 do for y = 2, -2, -1 do s = s + pic(p + vec2(x, y) / size).x end end return s / 25",
        "local s = 0 while s < 5 do s = s + 1 if s == 3 then break end end return s",
        "local s = 0 while true do if s > 3 then break else s = s + 1 end end return s",
        "if p.x > 1 then return pic(p) end local h = p.x > 0 and 1 or 2 return math.sin(h) * 2",
        "if p.x > 1 and p.y > 1 or p.x < 0 then return 1 else return 0 end",
        "local x, y = p:unpack() return math.max(math.sin(x), math.abs(y), 0.5)",
        "local v = vec3(1, 2, 3) return pic(p):dot(v:normalize()) * v:length()",
        "local c = pic(p) return c:lerp(vec3(1, 1, 1) * c:dot(vec3(.3, .6, .1)), 0.5)",
        "local on = not (p.x == p.y or p.x ~= 2) return on and p.x or p.y",
        "return p.x < .3 and 0 or p.x < .6 and .5 or 1",
        "return (p.x % 0.1) * 10 // 1 + p.y ^ 2 + p.y ^ -1.5 + 7 % 3 + 2 ^ 8",
        "local step = p.x - 0.5 local s = 0 for i = 0, 1, step do s = s + i if s > 9 then break end end return step > 0 and s or 0",
        "p = p * 2 return pic(p)",
        "return p.x > .5 and pic(p) or pic(p) * .2",
        "return math.pi / math.fmod(p.x, 2) + math.atan(p.y, p.x)",
        "return p.x, p.y, p.x * p.y",
        "local a, b = p.x, p.y a, b = b, a if a > b then a, b = b, a + 1 end return a, b, a - b",
        "local s = 0 for i = 1, 3 do for j = i, 1, -1 do if j == 2 then s = s + p.y else s = s * 2 + 1 end end end return s",
        "local s, n = p.x, 0 while s < 5 do s = s * 1.5 + .1 n = n + 1 if n == 6 then break end end return s, n, 0",
        "for i = 0, 1, .125 do if i > p.x then return i end end return 7",
        "return (p.x - .5) % .3, (p.y - .5) // .2, (p.x - .5) ^ 3",
        "return (p.x - .5) ^ 2, p.y ^ 2.5, -p.x ^ 2",
        "return p.x > .3 and p.y or p.x > .1 and 2 or 3",
        "local on = p.x > .5 or not (p.y > .5) if not on then return 0 end return on and 1 or 2",
        "local v = vec3(p.x, p.y, 1) return v:dot(vec3(1, 2, 3)), v:length(), v:normalize().x",
        "local v = p * 2 - vec2(1, 1) return v.x, (-v).y, v == p and 1 or 0",
        "return math.max(p.x, p.y, .4), math.min(p.x, .3), math.floor(p.x * 5)",
        "return tri(p.x * 3) * amt, tri(p.y * 2), on and tint.y or 0",
        "local q = p q = q * 2 local r = q q = q + p return q.x, r.x, r.y",
        "local a = p.x local b = a a = a + 1 for i = 1, 2 do b = a a = a * 2 end return a, b, 0",
        // a power that `pow` alone gets wrong
        "return (p.x - 2) ^ 5, (p.x - p.x) ^ (p.y - p.y), (p.x - 2) ^ 4",
        // as many turns as Lua takes: three, not four, as .1 + .1 + .1 > .3
        "local n = 0 for i = 0, .3, .1 do n = n + 1 end return n",
        "local n = 0 for i = 3, 1 do n = n + 1 end return n",
        "return math.huge > p.x and 1 or 2",
        "local best = math.huge for i = 1, 5 do best = math.min(best, math.abs(p.x * 5 - i)) end return best",
        "local whole, rest = math.modf(p.x * 7 - 3) return whole, rest, math.log(8, 2)",
        "return flr(p.x * 5) + now()",
        "return math.exp(p.x), math.sqrt(p.y), math.ceil(p.x * 3)",
    ] {
        same(&body(b));
    }
}

/// Every row of what Petrichor's own translator got wrong or refused.
#[test]
fn what_used_to_be_wrong() {
    for b in [
        // all of a call's values, not the first
        "local c = pic(p) return vec3(c:unpack())",
        "local c = pic(p) return c:unpack()",
        "local c = pic(p) return 5, p:unpack()",
        "return math.max(0, pic(p):unpack())",
        // a call that isn't last gives one
        "return vec3(p:unpack(), p.y, 1)",
        // `continue`
        "local s = 0 for i = 1, 9 do if i % 2 == 0 then continue end s = s + i end return s",
        "local s = 0 for i = 1, 9 do if p.x > .3 then if i == 2 then continue end s = s + i end s = s + p.y end return s",
        "local s, i = 0, 0 while i < 9 do i += 1 if i > 2 then if i == 5 then continue end s += i end s += 1 end return s",
        "local s = 0 for i = 1, 5 do local k = i * p.x if k > 1 then local z = k continue end s = s + k end return s",
        // `repeat`
        "local s = 0 repeat s = s + p.x + .5 until s > 3 return s",
        "local s = 0 repeat local k = s + 1 s = k until k > 3 return s",
        "local s = 0 repeat s = s + 1 if s == 2 then break end until s > p.x * 9 return s",
        "local s, n = 0, 0 repeat n = n + 1 local k = n if n % 2 == 0 then continue end s = s + n until k > 6 return s, n, 0",
        "local n = 0 repeat repeat n += 1 if n == 3 then continue end n += p.x until n > 5 while n < 9 do n += 1 end until n > 8 return n",
        // a local with no value at first
        "local c if p.x > .5 then c = 1 else c = 2 end return c",
        "local c if p.x > .5 then c = pic(p) elseif p.y > .5 then c = vec3(1, 1, 1) else c = vec3(2, 0, 0) end return c",
        "local c, d if p.x > .5 then c, d = 1, p else c, d = 2, p * 2 end return c, d:unpack()",
        "local c if p.x > .5 then return 0 else c = 2 end return c",
        "local c repeat c = p.x until true return c",
        "local c while true do c = p.x if c > 0 then break end end return c",
        // local functions
        "local g = function(x) return x * 2 end return g(p.x)",
        "local g = x -> x * 2 return g(p.x) + g(1)",
        "local function g(x, y) return x + y end return g(g(p.x, 1), p.y)",
        "local k = p.x * 2 local g = x -> x * k return g(2), g(k), k",
        "local k = p.x local g = x -> x + k local h = x -> g(x) * k return h(3)",
        "local s = 0 for i = 1, 3 do local g = x -> x * i s = s + g(p.x) end return s",
        // several values
        "local function g(x) return x, x * 2 end local a, b = g(p.x) return a, b, 1",
        "local function g(x) return x, pic(p), true end local a, b, c = g(p.x) return c and b * a or b",
        "local function g(x) return x, x + 1, x + 2 end return g(p.x)",
        "local function g(x) return x, x + 1 end return p.y, g(p.x)",
        // whole numbers
        "return 5 & 3, 5 | 3, 5 ~ 3",
        "local x = math.floor(p.x * 40) return x & 6, x | 9, x ~ 5",
        "local x = math.floor(p.x * 40) return x << 2, x >> 1, ~x",
        // patterns
        "local {x, y} = p return x, y, 0",
        "local q: vec2 = p * 2 local n: number = q.x return n",
    ] {
        same(&body(b));
    }
}

#[test]
fn it_follows_functions_and_tables_wherever_they_are() {
    // captured by the function
    same("local function wave(x) return math.sin(x * 3) end
          local k = 4
          function f(p) return wave(p.x) * k end");
    // ... and by what that calls, with values of its own
    same("local function adder(n) return function(x) return x + n end end
          local one, two = adder(1), adder(2)
          function f(p) return one(p.x), two(p.x), 0 end");
    // in tables, at any depth
    same("pal = {vec3(1, 0, 0), vec3(0, 1, 0)} cfg = {speed = 2, more = {k = 3}}
          util = {} function util.twice(x) return x * 2 end
          function f(p) return pal[2] * cfg.speed + pal[1] * util.twice(p.x) * cfg.more.k end");
    same("local obj = {k = 3} function obj:scale(x) return x * self.k end
          function f(p) return obj:scale(p.x) end");
    // a function given to a function
    same("function blur(q, get, d) return (get(q) + get(q + vec2(d, 0))) / 2 end
          function f(p, pic) return blur(p, pic, .5) end");
    same("function twice(g, x) return g(g(x)) end
          function f(p) local k = p.y return twice(x -> x * k + 1, p.x) end");
    // the library under another name
    same("local sin, V = math.sin, vec3 function f(p) return V(sin(p.x), sin(p.y), 1) end");
    // an argument that isn't given
    same("function g(x, k) k = k or 2 return x * k end
          function f(p) return g(p.x), g(p.x, 3), 0 end");
    same("function g(x, k) if k then x = x + k end return x end
          function f(p) return g(p.x), g(p.x, 3), 0 end");
}

#[test]
fn vectors_methods() {
    for b in [
        "local a, b = vec3(p.x, p.y, 1), vec3(1, -2, p.x) return a:cross(b)",
        "local a, b = vec3(p.x, p.y, 1), vec3(0, 1, 0) return a:reflect(b)",
        "local a, b = vec3(p.x, p.y, 1), vec3(1, -2, p.x) return a:distance(b), a:angle(b), a:length_squared()",
        "local a, b = vec3(p.x, p.y, 1), vec3(1, -2, p.x) return a:project(b)",
        "local a, b = vec3(p.x, p.y, 1), vec3(1, -2, p.x) return a:min(b) + a:max(b) * 3",
        "return (vec3(p.x, p.y, -1) * 4):floor() + vec3(p.x, -p.y, -1):abs()",
        "return (vec3(p.x, p.y, -1) * 4):clamp(0, vec3(1, 2, 3))",
        "return vec3(p.x, p.y, 1):with_y(5):with_z(p.x)",
        "return vec3(1, 2, 3):lerp(vec3(p.x, p.y, 0), 1.5)",
        "return vec.dot(p, p), vec3().x, vec2(1).y",
        "return 2 / vec3(p.x, p.y, 1)",
    ] {
        same(&body(b));
    }
    // Lua gives NaN here; a shader's is a black hole that spreads
    let mut m = make("function f(p) return (vec3() * p.x):normalize() end").unwrap();
    let got = m.ready().run("lua_main", vec![vec2(1., 1.), vec2(1., 1.)]).floats();
    assert_eq!(got, [0., 0., 0.]);
}

/// Hardly any rounding here. (The random programs, all in whole numbers, compare exactly.)
#[test]
fn quat_arithmetic() {
    for b in [
        // not of unit length, on purpose
        "local q, r = quat(p.x, 2, -1, .5), quat(1, p.y, 3, -2) local a = q * r return a.x, a.y, a.z + a.w * 10",
        "local q, r = quat(p.x, 2, -1, .5), quat(1, p.y, 3, -2) return (q * r) * vec3(1, p.x, 2)",
        "return quat(p.x, 2, p.y, .5) * vec3(1, p.x, 2)",
        "return -quat(p.x, 2, p.y, .5) * vec3(1, p.x, 2) + (-quat(p.x, 0, 0, 1)).x",
        "local q = quat(1, 2, 3, 4) q *= quat(p.x, 1, 0, 2) return q * vec3(1, 0, 0)",
        "local i = quat() return i.x, i.w, (i * vec3(p.x, p.y, 1)).y",
        "local q = quat(p.x, 1, 2, 3) return q == quat(p.x, 1, 2, 3) and 1 or 0, q ~= quat(1, 1, 2, 3) and 1 or 0, q == -q and 1 or 0",
        "local q = quat(p.x, 1, 2, 3):inverse() return q.x, q.y + q.z * 4, q.w",
        "local q = quat(1, 2, 3, 4):with_x(p.x):with_y(p.y):with_z(5):with_w(6) return q.x, q.y, q.z * q.w",
        "local q = quat(p.x, 1, 2, 3) return q:length_squared(), q:dot(quat(1, p.y, 1, 1)), q:length()",
        "local q = quat(p.x, 1, 2, 3):normalize() return q.x, q.y, q.w",
        "local {x, y = b, w} = quat(p.x, p.y, 2, 3) return x, b, w",
        "local Q = quat local q = Q(p.x, 1, 2, 3) return q.x, vec.dot(q, q), vec.length(q)",
        // through branches, loops and functions
        "local q if p.x > .5 then q = quat(p.x, 1, 0, 1) else q = quat() end return q * vec3(1, 2, 3)",
        "local q = quat() for i = 1, 3 do q = q * quat(p.x, 0, i, 1) end return q * vec3(1, 2, 3)",
        "local q = p.x > .5 and quat(p.x, 1, 0, 1) or quat(0, 0, p.y, 1) return q * vec3(1, 2, 3)",
        "local g = (q, v) -> q * v return g(quat(p.x, 1, 0, 1), vec3(1, 2, 3))",
        "local function g(x) return quat(x, 0, 1, 1), x end local q, x = g(p.x) return q * vec3(x, 2, 3)",
    ] {
        close(&body(b), 1e-5);
    }
}

/// Rotations, and every special case glam has.
#[test]
fn quats_turn_as_in_lua() {
    for b in [
        "return quat.axis(vec3(p.x, 1, p.y), p.x * 6 - 3) * vec3(1, 2, 3)",
        "return quat.axis(vec3(0, 0, 9), p.y) * vec3(p.x, 0, 0)",
        "return quat.euler(p.x * 6 - 3, p.y * 3 - 1.5, 2) * vec3(1, 2, 3)",
        "return quat.euler(p.x, p.y, 2):euler()",
        "return quat.between(vec3(p.x, 1, 0), vec3(0, p.y, -2)) * vec3(p.x, 1, 0)",
        "return quat.look(vec3(p.x - .5, p.y - .5, .3)) * vec3(1, 2, 3)",
        "return quat.look(vec3(p.x - .5, p.y - .5, -.3), vec3(1, 0, 0)) * vec3(1, 2, 3)",
        "return quat.look(vec3(p.x - .5, p.y - .5, -.3), vec3(0, -1, 0)) * vec3(1, 2, 3)",
        "return quat.look(vec3(p.x - .5, p.y - .5, .3), vec3(-1, -1, 0)) * vec3(1, 2, 3)",
        "local q = quat.axis(vec3(p.x, 1, p.y), 2) return q:axis()",
        "local q = quat.axis(vec3(p.x, 1, p.y), p.x * 6) return q:angle(), (-q):angle(), q:angle('ignored')",
        "return quat.axis(vec3(0, 1, 0), p.x):slerp(quat.axis(vec3(1, 1, 0), 2), p.y) * vec3(1, 2, 3)",
        "return quat.axis(vec3(0, 1, 0), p.x):lerp(quat.axis(vec3(1, 1, 0), 2), p.y) * vec3(1, 2, 3)",
        // the long way round
        "return quat.axis(vec3(0, 1, 0), p.x):slerp(-quat.axis(vec3(1, 1, 0), 2), p.y) * vec3(1, 2, 3)",
        "return quat.axis(vec3(0, 1, 0), p.x):lerp(-quat.axis(vec3(1, 1, 0), 2), p.y) * vec3(1, 2, 3)",
        // no axis, no direction
        "local q = quat.axis(vec3(), p.x) return q.x, q.z, q.w",
        "local q = quat.between(vec3(), vec3(p.x, 0, 1)) return q.x, q.z, q.w",
        "local q = quat.between(vec3(p.x, 0, 1), vec3()) return q.x, q.z, q.w",
        "local q = quat.look(vec3()) return q.x, q.z, q.w",
        "return quat():axis()",
        "return quat():angle(), quat(0, 0, 0, 2):angle(), quat(0, 0, 0, -1):angle()",
        // the same way, and opposite ways, where a zero has a sign
        "local v = vec3(p.x, p.y, 1) return quat.between(v, v * 3) * vec3(1, 2, 3)",
        "return quat.between(vec3(1, 0, 0), vec3(-1, 0, 0)) * vec3(1, p.x, 3)",
        "return quat.between(-vec3(1, 0, 0), vec3(1, 0, 0)) * vec3(1, p.x, 3)",
        "return quat.between(vec3(0, 0, -2), vec3(0, 0, 1)) * vec3(1, p.x, 3)",
        // up is where it looks
        "return quat.look(vec3(0, 3, 0)) * vec3(1, p.x, 3)",
        "return quat.look(vec3(0, -1, 0)) * vec3(1, p.x, 3)",
        "return quat.look(vec3(0, 0, -1)) * vec3(1, p.x, 3)",
        "return quat.look(vec3(p.x, 0, 0), vec3(1, 0, 0)) * vec3(1, p.x, 3)",
        "local up return quat.look(vec3(p.x, 1, 0), up) * vec3(1, p.x, 3)",
        "local function g(d, up) return quat.look(d, up) end return g(vec3(p.x, 1, 0)) * vec3(1, 2, 3)",
        // straight up and down
        "return quat(0, .5, 0, .5):euler()",
        "return quat(.5, .5, .5, .5):euler()",
        "return quat(.5, -.5, .5, .5):euler()",
        // almost the same, and exactly
        "local q = quat.axis(vec3(0, 1, 0), 1) return q:slerp(q, p.x) * vec3(1, 2, 3)",
        "return quat.axis(vec3(0, 1, 0), 1):slerp(quat.axis(vec3(0, 1, 0), 1.0002), p.x) * vec3(1, 2, 3)",
        "return quat.axis(vec3(0, 1, 0), 1):slerp(quat.axis(vec3(0, 1, 0), 1.01), p.x) * vec3(1, 2, 3)",
        // not of unit length
        "return quat(1, 2, p.x, 3):slerp(quat(p.y, 1, 1, 0), .3) * vec3(1, 2, 3)",
        "return quat(.1, .2, .3, .1):slerp(quat(.2, p.y, .1, 0), .3) * vec3(1, 2, 3)",
        "return quat(1, 2, p.x, 3):lerp(quat(p.y, 1, 1, 0), .3) * vec3(1, 2, 3)",
        "return quat(1, 2, p.x, 3):euler()",
        "return quat(1, 2, p.x, 3):axis() * quat(1, 2, p.x, 3):angle()",
    ] {
        // sines and arc tangents in f32
        close(&body(b), 2e-5);
    }
    // the one that differs: Lua gives NaN
    let mut m = make("function f(p) local q = quat(0, 0, 0, 0):normalize() return q.x, q.y, q.w end").unwrap();
    assert_eq!(m.ready().run("lua_main", vec![vec2(1., 1.), vec2(1., 1.)]).floats(), [0., 0., 0.]);
}

#[test]
fn quats_from_outside() {
    let src = "spin = quat.axis(vec3(0, 1, 0), 1) cfg = {turn = quat(1, 0, 0, 1), sky = vec4(1, 2, 3, 4)}
               local tilt = quat.euler(1, 2, 3)
               function f(p) return spin * tilt * (cfg.turn * vec3(p.x, p.y, 1)) + vec3(cfg.sky.x, 0, 0) end";
    close(src, 2e-6);
    let mut m = make(src).unwrap();
    assert_eq!(m.shader.input_types().collect::<Vec<_>>(), [Ty::Quat, Ty::Quat, Ty::Quat, Ty::Vec(4)]);
    assert!(m.read().unwrap().contains(&[1., 0., 0., 1.]));
    m.lua("cfg.turn = quat(5, 6, 7, 8)");
    assert!(m.read().unwrap().contains(&[5., 6., 7., 8.]));
    // they look alike to WGSL, but not to the code that was written for them
    m.lua("cfg.turn = vec4(5, 6, 7, 8)");
    assert_eq!(m.read(), None);
    m.lua("cfg.turn = quat() cfg.sky = quat()");
    assert_eq!(m.read(), None);
    m.lua("cfg.sky = vec4()");
    assert!(m.read().is_some());
}

#[test]
fn a_quat_is_no_vec4() {
    // a function is written for each
    let mut m = make_with(
        "function g(a, b) return a * b end
         function f(q, v) return g(q, q), g(v, v) end",
        &Options::new().param(Ty::Quat).param(Ty::Vec(4)).entry("go"),
    )
    .unwrap();
    assert_eq!(m.shader.returns, [Ty::Quat, Ty::Vec(4)]);
    let v = T::L([1., 2., 3., 4.].map(T::F).into());
    assert_eq!(m.ready().run("go", vec![v.clone(), v]).floats(), [8., 16., 24., 2., 1., 4., 9., 16.]);
    // only the helpers it uses, and each once
    let code = m.shader.code;
    assert_eq!((code.matches("fn silt_").count(), code.matches("fn silt_qmul(").count()), (1, 1), "{code}");
    let code = make("function f(p) return quat.axis(vec3(1, 0, 0), 1) * quat.look(vec3(1, 0, 0)) * vec3(1, 2, 3) end")
        .unwrap()
        .shader
        .code;
    assert_eq!(code.matches("fn silt_unit(").count(), 1, "{code}");

    // what the VM refuses as well
    for (b, want) in [
        ("q + q", "'+' between a quat and a quat"),
        ("q - q", "'-' between a quat and a quat"),
        ("q / q", "'/' between a quat and a quat"),
        ("q ^ 2", "'^' between a quat and a number"),
        ("q * 2", "'*' between a quat and a number"),
        ("2 * q", "'*' between a number and a quat"),
        ("vec3(1, 2, 3) * q", "'*' between a vec3 and a quat"),
        ("q * vec4(1, 2, 3, 4)", "'*' between a quat and a vec4"),
        ("q * vec2(1, 2)", "'*' between a quat and a vec2"),
        ("q < q", "'<' between a quat and a quat"),
        ("q.r", "'r' is not a field of quat"),
        ("q[1]", "a quat has no numbered fields"),
        ("q:distance(q)", "':distance()' of a quat"),
        ("q:min(q)", "':min()' of a quat"),
        ("q:max(q)", "':max()' of a quat"),
        ("q:abs()", "':abs()' of a quat"),
        ("q:floor()", "':floor()' of a quat"),
        ("q:clamp(0, 1)", "':clamp()' of a quat"),
        ("q:project(q)", "':project()' of a quat"),
        ("q:cross(q)", "':cross()' of a quat"),
        ("q:reflect(q)", "':reflect()' of a quat"),
        ("q:unpack()", "':unpack()' of a quat"),
        ("q:dot(vec4(1, 2, 3, 4))", "wants a quat, not a vec4"),
        ("q:slerp(vec4(1, 2, 3, 4), 1)", "wants a quat, not a vec4"),
        ("q:lerp(q)", "wants a number"),
        ("vec4(1, 2, 3, 4):slerp(q, 1)", "':slerp()' of a vec4"),
        ("vec3(1, 2, 3):inverse()", "':inverse()' of a vec3"),
        ("math.abs(q)", "'math.abs' wants a number, not a quat"),
        ("math.max(q, q)", "'math.max' wants a number, not a quat"),
        ("quat(1, 2)", "'quat' wants a number more"),
        ("quat(1, 2, 3, q)", "'quat' wants a number, not a quat"),
        ("quat.axis(1, vec3(1, 2, 3))", "'quat.axis' wants a vec3, not a number"),
        ("quat.euler(1, 2)", "'quat.euler' wants a number more"),
        ("quat.look(vec3(1, 2, 3), 1)", "'quat.look' wants a vec3, not a number"),
    ] {
        let src = format!("function f(p)\n local q = quat(p.x, 0, 0, 1)\n local r = {b}\n return 1 end");
        let e = make(&src).err().unwrap_or_else(|| panic!("{b} was taken"));
        assert!(e.to_string().contains(want), "{b}\n said: {e}\n want: {want}");
        assert_eq!(e.line(), 3, "{b}: {e}");
        let (mut lua, mut compiler) = (Lua::new_with_standard(), Compiler::new());
        let ran = lua.run(Some("t"), &format!("{src} return f(vec2(1, 2))"), &mut compiler);
        assert!(ran.is_err(), "Lua takes {b}: {ran:?}");
    }
    // the VM says these differ, a shader has no way to compare them
    let e = make("function f(p) return quat() == vec4(0, 0, 0, 1) and 1 or 0 end").err().unwrap();
    assert!(e.message.contains("'==' between a quat and a vec4"), "{e}");
}

#[test]
fn the_right_side_of_and_or_only_runs_when_it_counts() {
    same("function slow(x) local s = 0 for i = 1, 5 do s = s + x end return s end
          function f(p) return p.x > .5 and slow(p.y) or slow(p.x) * 2 end");
    same("function big(x) return x > .5 end
          function f(p) return (big(p.x) or big(p.y)) and 1 or 0 end");
    let m = make("function g(x) return x * 2 end function f(p) return p.x > .5 and g(p.x) or 0 end");
    let code = m.unwrap().shader.code;
    assert!(code.contains("if (t") && code.contains("select("), "{code}");
}

#[test]
fn it_reads_outside_numbers_again() {
    let mut m = make(
        "amt = 3 on = true tint = vec3(1, 2, 3) cfg = {k = 9} local depth = 0.5
         function set(d) depth = d end
         function wave(x, k) return math.sin(x * k) * amt end
         function f(p, pic)
             local c = pic(p + vec2(depth, cfg.k)) * tint
             if on then c = c * wave(p.x, 2) + c * wave(1, 2) end
             return c
         end",
    )
    .unwrap();
    m.ready();
    let v = m.read().unwrap();
    assert_eq!(v.len(), m.shader.input_types().len());
    for want in [[3., 0., 0., 0.], [1., 0., 0., 0.], [1., 2., 3., 0.], [0.5, 0., 0., 0.], [9., 0., 0., 0.]] {
        assert!(v.contains(&want), "{want:?} in {v:?}");
    }
    assert_eq!(v.len(), 5);
    // `wave` is used with one set of types, so it's there once
    assert_eq!(m.shader.code.matches("wave(").count(), 3);

    m.lua("amt = 4 cfg = {k = 7} set(0.25)");
    let v = m.read().unwrap();
    for want in [[4., 0., 0., 0.], [7., 0., 0., 0.], [0.25, 0., 0., 0.]] {
        assert!(v.contains(&want), "{want:?} in {v:?}");
    }
    // another type, or nothing at all, takes a new shader
    m.lua("amt = vec2(1, 2)");
    assert_eq!(m.read(), None);
    m.lua("amt = 1");
    assert!(m.read().is_some());
    m.lua("cfg = nil");
    assert_eq!(m.read(), None);
    m.lua("cfg = {k = 1}");
    // so does another function
    m.lua("function wave(x, k) return x end");
    assert_eq!(m.read(), None);
}

#[test]
fn it_returns_what_it_returns() {
    let o = Options::new().param(Ty::Num).entry("go");
    let go = |src: &str| {
        let mut m = make_with(src, &o).unwrap_or_else(|e| panic!("{src}\n{e}"));
        let got = m.ready().run("go", vec![T::F(3.)]).floats();
        (m.shader.returns.clone(), got)
    };
    assert_eq!(go("function f(x) return x * 2 end"), (vec![Ty::Num], vec![6.]));
    assert_eq!(go("function f(x) return x > 2 end"), (vec![Ty::Bool], vec![1.]));
    assert_eq!(
        go("function f(x) return x, vec2(1, x), x < 1 end"),
        (vec![Ty::Num, Ty::Vec(2), Ty::Bool], vec![3., 1., 3., 0.])
    );
}

#[test]
fn a_host_function_is_known_by_name() {
    let o = opts().alias("snap", "math.floor").function("math.random", &[], Ty::Num, "now");
    let mut m = make_with("function snap(x) return x end function f(p) return math.random() end", &o).unwrap();
    assert_eq!(m.ready().run("lua_main", vec![vec2(0., 0.), vec2(0., 0.)]).floats(), [1.5; 3]);
}

#[test]
fn the_limit_on_turns() {
    let e = make("function f(p)\n local s = 0\n for i = 1, 300 do s = s + 1 end\n return s end").err().unwrap();
    assert!(e.message.contains("more than 256 times"), "{e}");
    assert_eq!(e.line(), 3);
    let mut m = make_with(
        "function f(p) local s = 0 for i = 1, 300 do s = s + 1 end return s end",
        &opts().max_turns(300),
    )
    .unwrap();
    assert_eq!(m.ready().run("lua_main", vec![vec2(0., 0.), vec2(0., 0.)]).floats(), [300.; 3]);
    // one that can't be counted ahead stops there
    for b in ["while p.x < 9 do s = s + 1 end", "repeat s = s + 1 until p.x > 9", "for i = 1, p.x * 1e6 do s = s + 1 end",
              "repeat s = s + 1 if p.x > 5 then continue end until p.x > 9"] {
        let mut m = make(&format!("function f(p) local s = 0 {b} return s end")).unwrap();
        assert_eq!(m.ready().run("lua_main", vec![vec2(1., 1.), vec2(1., 1.)]).floats(), [256.; 3], "{b}");
    }
}

#[test]
fn what_it_cant_is_said_plainly() {
    for (src, want) in [
        ("function f(p) return {1} end", "tables"),
        ("function f(p) return 'a' end", "strings"),
        ("function f(p) z = 1 return 1 end", "sets a global"),
        ("function f(p) return zip end", "'zip' is nil"),
        ("function f(p) return zip(1) end", "'zip', which is nil"),
        ("function f(p) return g(p) end function g(q) return f(q) end", "calls itself"),
        ("local function g(x) if x > 1 then return 1 end return g(x + 1) end function f(p) return g(p.x) end", "calls itself"),
        ("function f(p) local function g(x) return g(x) end return g(p.x) end", "calls itself"),
        ("function g(x) return x.q end function f(p) return g(p) end", "in 'g': 'q' is not a field of vec2"),
        ("function f(p) if p.x > 1 then return 1 end end", "returns nothing"),
        ("function f(p) local c if p.x > 1 then c = 1 end return c end", "may still be nil"),
        ("function f(p) local c = 1 for i = 1, 3 do c = c + 1 if p.x > 1 then c = nil end end return 1 end", "set to nil in a loop"),
        ("local t = {f = f} function f(p) return t end", "tables"),
        ("function f(p) return p + vec3(1, 2, 3) end", "between a vec2 and a vec3"),
        ("function f(p) for k, v in pairs(p) do end return 1 end", "for i = a, b"),
        ("function f(p) print(p) return 1 end", "'print' can't be called"),
        ("function f(p) p.x = 1 return 1 end", "make a new vector"),
        ("function f(p) return p.x > 1 and 1 end", "'or y'"),
        ("function f(p) local c = 1 if p.x > 1 then c = p end return c end", "a number in one place and a vec2 in another"),
        ("function f(p, pic) return pic(1) end", "'pic' takes"),
        ("function f(p) return p end", "it returns a vec2, not a vec3"),
        ("function f(p, a, b, c) return 1 end", "takes 4 arguments"),
        ("function f(...) return 1 end", "'...'"),
        ("function f(p) local k = 1 local g = x -> x * k k = 2 return g(1) end", "after making a function"),
        ("function f(p) return p.x // 0 / 0 * (0 / 0) end", "not a number"),
        ("q = quat() function f(p) return q end", "it returns a quat, not a vec3"),
        ("function f(p) return math.randomseed(1) end", "'math.randomseed' can't be called"),
    ] {
        match make(src) {
            Ok(m) => panic!("{src} was taken:\n{}", m.shader.code),
            Err(e) => assert!(e.to_string().contains(want), "{src}\n said: {e}\n want: {want}"),
        }
    }
}

#[test]
fn an_error_has_its_line() {
    let e = make("function g(q)\n  local a = 1\n  return q + vec3(1, 2, 3)\nend\nfunction f(p)\n  return g(p)\nend")
        .err()
        .unwrap();
    assert_eq!((e.line(), e.function.as_deref()), (3, Some("g")));
    assert_eq!(e.to_string(), "line 3: in 'g': '+' between a vec2 and a vec3");
}

/// Constants WGSL would work out ahead of time, and refuse the shader over.
#[test]
fn constants_dont_break_the_shader() {
    for b in [
        "return math.max(-1, 2), math.min(1, p.x), math.atan(1, 0)",
        "return math.fmod(-7, 3), math.log(8), math.abs(-3)",
        "return math.max(1 / 0, p.x) > 1 and 1 or 0",
        "return p.x / 4 % 3, 1e-9 * p.x, 1e30 * p.x / 1e30",
    ] {
        same(&body(b));
    }
    make("function f(p) return math.log(0, 0), math.sqrt(-1) > 1 and 1 or 0, p.x / 0 end").unwrap().ready();
}

// ---- programs nobody wrote ---------------------------------------------------

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) % n
    }
    fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[self.below(of.len() as u64) as usize]
    }
    fn num(&mut self) -> &'static str {
        self.pick(&["a", "b", "c", "1", "3", "a + b", "g(c)", "(a > 2 and b or c)", "p.x", "b * 2 - c",
                    "(b > 1 and g(a) or 1)", "h(b, c)", "q.y", "(q == whole(q) and 2 or a)"])
    }
    fn quat(&mut self) -> String {
        let (n, m) = (self.num(), self.num());
        match self.below(6) {
            0 => format!("quat({n}, 1, {m}, 2)"),
            1 => format!("q * quat({n}, 0, 1, {m})"),
            2 => format!("quat(1, {n}, 2, 0) * q"),
            3 => "-q".into(),
            4 => format!("q:inverse():with_y({n})"),
            _ => format!("(({}) and q or quat({n}, {m}, 1, 3))", self.cond()),
        }
    }
    fn cond(&mut self) -> String {
        let (x, y, op) = (self.num(), self.num(), self.pick(&["<", ">", "==", "~=", "<=", ">="]));
        let one = format!("{x} {op} {y}");
        match self.below(6) {
            0 => format!("{one} and {}", self.cond()),
            1 => format!("{one} or {}", self.cond()),
            2 => format!("not ({one})"),
            _ => one,
        }
    }
    fn block(&mut self, deep: u32, in_loop: bool) -> String {
        let mut s = String::new();
        for _ in 0..1 + self.below(3) {
            let var = self.pick(&["a", "b", "c"]);
            // small and whole or in quarters, so that f32 and f64 agree exactly
            let set = format!("{var} = ({}) % 8 ", self.num());
            s += &match self.below(if deep == 0 { 7 } else { 15 }) {
                0..=2 => set,
                3 if in_loop => format!("if {} then {} end ", self.cond(), self.pick(&["break", "continue"])),
                3 => set,
                4 if in_loop && self.below(3) == 0 => format!("do {} end ", self.pick(&["break", "continue"])),
                4 => format!("if {} then return {}, {}, 1 end ", self.cond(), self.num(), self.num()),
                5 => format!("q = whole({}) ", self.quat()),
                6 => format!("{var} = ({} * vec3({}, 1, c)).{} // 1 % 8 ", self.quat(), self.num(), self.pick(&["x", "y", "z"])),
                7 => format!("if {} then {}end ", self.cond(), self.block(deep - 1, in_loop)),
                8 => format!("if {} then {}else {}end ", self.cond(), self.block(deep - 1, in_loop), self.block(deep - 1, in_loop)),
                9 => format!("if {} then {}elseif {} then {}else {}end ", self.cond(), self.block(deep - 1, in_loop),
                             self.cond(), self.block(deep - 1, in_loop), self.block(deep - 1, in_loop)),
                10 => format!("while n < 40 and ({}) do n = n + 1 {}end ", self.cond(), self.block(deep - 1, true)),
                11 => format!("repeat n = n + 1 local r = {} {}until n > 40 or r > 2 or {} ", self.num(), self.block(deep - 1, true), self.cond()),
                12 => format!("for i = 1, {} do {var} = (i + {var}) % 8 {}end ", self.pick(&["3", "4", "c"]), self.block(deep - 1, true)),
                13 => format!("local d if {} then d = {} {}else d = 2 end {var} = d % 8 ", self.cond(), self.num(), self.block(deep - 1, in_loop)),
                _ => format!("do local z = {} local u = x -> x + z {var} = u({}) % 8 end ", self.num(), self.num()),
            };
        }
        s
    }
}

#[test]
fn random_programs_say_what_lua_says() {
    // 20 times this has been run; it takes a while without optimizations
    let mut r = Rng(0x5eed);
    let mut refused = vec![];
    const N: usize = 400;
    for _ in 0..N {
        let src = format!(
            "function g(x) if x > 3 then return x - 2 end return x + .25 end
             function h(x, y) local s = 0 for i = 1, 3 do if x > y then continue end s = s + i end return s end
             function whole(q) return quat(q.x // 1 % 8, q.y // 1 % 8, q.z // 1 % 8, q.w // 1 % 8) end
             function f(p) local a, b, c, n, q = p.x, p.y, 2, 0, quat(1, 2, 0, 3) {} return a, b, c + q.x + q.z * 8 end",
            r.block(3, false)
        );
        let mut m = match make(&src) {
            Ok(m) => m,
            Err(e) => {
                refused.push(format!("{e}\n{src}"));
                continue;
            }
        };
        let mut shader = m.ready();
        for (x, y) in [(0.25, 3.), (5., 1.5), (2., 2.), (7.75, 0.)] {
            let got = shader.run("lua_main", vec![vec2(x, y), vec2(8., 8.)]).floats();
            let ask = format!("return vec3(f(vec2({x}, {y})))");
            let want = match m.lua.run(Some("t"), &ask, &mut m.compiler) {
                Ok(ExVal::Vec3(v)) => v,
                other => panic!("Lua, at {x}, {y}: {other:?}\n{src}"),
            };
            assert_eq!(got, want.0.to_array(), "at {x}, {y}\n{src}\n{}", m.shader.code);
        }
    }
    assert!(refused.is_empty(), "{} of {N} refused, the first:\n{}", refused.len(), refused[0]);
}
