//! Native functions for the `vector` feature: the `vec2`/`vec3`/`vec4` global
//! constructors and the `vec` method library (`:length()`, `:dot()`, …). Methods
//! receive the vector as their first argument (the implicit `self`), dispatched
//! through the `vec` table exactly like the `string` library.
//!
//! Arguments arrive through the typed `FromLuaMulti` conversions: a tuple reads the
//! call's argument slice in place, where `Vec<Value>` would copy it into a fresh
//! allocation on every call.

use gc_arena::Mutation;

use crate::error::SiltError;
use crate::lua::VM;
use crate::userdata::InnerResult;
use crate::value::Value;
use crate::vec::{Vec2, Vec3, Vec4};

fn bad_self(name: &str) -> SiltError {
    SiltError::Custom(format!("bad argument #1 to '{name}' (vector expected)"))
}

fn bad_other(name: &str) -> SiltError {
    SiltError::Custom(format!("bad argument #2 to '{name}' (same-dimension vector expected)"))
}

// ---- constructors (globals) ------------------------------------------------
// Components convert like any `f32` argument: numbers and integers, anything else 0.

pub fn vec2<'l>(_: &mut VM<'l>, _: &Mutation<'l>, (x, y): (f32, f32)) -> InnerResult<'l> {
    Ok(Value::Vec2(Vec2::new(x, y)))
}
pub fn vec3<'l>(_: &mut VM<'l>, _: &Mutation<'l>, (x, y, z): (f32, f32, f32)) -> InnerResult<'l> {
    Ok(Value::Vec3(Vec3::new(x, y, z)))
}
pub fn vec4<'l>(
    _: &mut VM<'l>,
    _: &Mutation<'l>,
    (x, y, z, w): (f32, f32, f32, f32),
) -> InnerResult<'l> {
    Ok(Value::Vec4(Vec4::new(x, y, z, w)))
}

// ---- methods (`vec` library; the first argument is self) -------------------

/// `v:length()` — Euclidean length, any dimension.
pub fn length<'l>(_: &mut VM<'l>, _: &Mutation<'l>, v: Value<'l>) -> InnerResult<'l> {
    let n = match v {
        Value::Vec2(v) => v.length(),
        Value::Vec3(v) => v.length(),
        Value::Vec4(v) => v.length(),
        _ => return Err(bad_self("length")),
    };
    Ok(Value::Number(n as f64))
}

/// A vector's components as separate return values (see [`unpack`]).
pub struct Components(u8, [f32; 4]);

impl<'a> crate::value::ToLuaMulti<'a> for Components {
    fn to_lua_multi(self, _: &VM<'a>, _: &Mutation<'a>) -> crate::value::ValuesResult<'a> {
        Ok(self.1[..self.0 as usize].iter().map(|c| Value::Number(*c as f64)).collect())
    }
}

/// `v:unpack()` — the components as separate values: `x, y` for a vec2, up to
/// `x, y, z, w` for a vec4.
pub fn unpack<'l>(_: &mut VM<'l>, _: &Mutation<'l>, v: Value<'l>) -> Result<Components, SiltError> {
    match v {
        Value::Vec2(v) => Ok(Components(2, [v.0.x, v.0.y, 0.0, 0.0])),
        Value::Vec3(v) => Ok(Components(3, [v.0.x, v.0.y, v.0.z, 0.0])),
        Value::Vec4(v) => Ok(Components(4, [v.0.x, v.0.y, v.0.z, v.0.w])),
        _ => Err(bad_self("unpack")),
    }
}

/// `v:length_squared()` — length², cheaper (no sqrt).
pub fn length_squared<'l>(_: &mut VM<'l>, _: &Mutation<'l>, v: Value<'l>) -> InnerResult<'l> {
    let n = match v {
        Value::Vec2(v) => v.length_squared(),
        Value::Vec3(v) => v.length_squared(),
        Value::Vec4(v) => v.length_squared(),
        _ => return Err(bad_self("length_squared")),
    };
    Ok(Value::Number(n as f64))
}

/// `v:normalize()` — unit vector in the same direction; returns a new vector.
pub fn normalize<'l>(_: &mut VM<'l>, _: &Mutation<'l>, v: Value<'l>) -> InnerResult<'l> {
    match v {
        Value::Vec2(v) => Ok(Value::Vec2(Vec2(v.normalize()))),
        Value::Vec3(v) => Ok(Value::Vec3(Vec3(v.normalize()))),
        Value::Vec4(v) => Ok(Value::Vec4(Vec4(v.normalize()))),
        _ => Err(bad_self("normalize")),
    }
}

/// `v:dot(w)` — dot product; both operands must be the same dimension.
pub fn dot<'l>(_: &mut VM<'l>, _: &Mutation<'l>, (a, b): (Value<'l>, Value<'l>)) -> InnerResult<'l> {
    let n = match (a, b) {
        (Value::Vec2(a), Value::Vec2(b)) => a.dot(b.0),
        (Value::Vec3(a), Value::Vec3(b)) => a.dot(b.0),
        (Value::Vec4(a), Value::Vec4(b)) => a.dot(b.0),
        (Value::Vec2(_) | Value::Vec3(_) | Value::Vec4(_), _) => return Err(bad_other("dot")),
        _ => return Err(bad_self("dot")),
    };
    Ok(Value::Number(n as f64))
}

/// `v:distance(w)` — Euclidean distance; same dimension.
pub fn distance<'l>(_: &mut VM<'l>, _: &Mutation<'l>, (a, b): (Value<'l>, Value<'l>)) -> InnerResult<'l> {
    let n = match (a, b) {
        (Value::Vec2(a), Value::Vec2(b)) => a.distance(b.0),
        (Value::Vec3(a), Value::Vec3(b)) => a.distance(b.0),
        (Value::Vec4(a), Value::Vec4(b)) => a.distance(b.0),
        (Value::Vec2(_) | Value::Vec3(_) | Value::Vec4(_), _) => {
            return Err(bad_other("distance"))
        }
        _ => return Err(bad_self("distance")),
    };
    Ok(Value::Number(n as f64))
}

/// `v:cross(w)` — cross product; 3D only.
pub fn cross<'l>(_: &mut VM<'l>, _: &Mutation<'l>, (a, b): (Value<'l>, Value<'l>)) -> InnerResult<'l> {
    match (a, b) {
        (Value::Vec3(a), Value::Vec3(b)) => Ok(Value::Vec3(Vec3(a.cross(b.0)))),
        (Value::Vec3(_), _) => Err(bad_other("cross")),
        _ => Err(SiltError::Custom(
            "bad argument #1 to 'cross' (vec3 expected)".into(),
        )),
    }
}

/// `v:reflect(n)` — `v` mirrored about the surface with normal `n` (`v - 2(v·n)n`);
/// `n` should be unit length. 2D or 3D, both operands the same dimension.
pub fn reflect<'l>(_: &mut VM<'l>, _: &Mutation<'l>, (v, n): (Value<'l>, Value<'l>)) -> InnerResult<'l> {
    match (v, n) {
        (Value::Vec2(v), Value::Vec2(n)) => Ok(Value::Vec2(Vec2(v.0 - 2.0 * v.dot(n.0) * n.0))),
        (Value::Vec3(v), Value::Vec3(n)) => Ok(Value::Vec3(Vec3(v.0 - 2.0 * v.dot(n.0) * n.0))),
        (Value::Vec2(_) | Value::Vec3(_), _) => Err(bad_other("reflect")),
        _ => Err(SiltError::Custom(
            "bad argument #1 to 'reflect' (vec2 or vec3 expected)".into(),
        )),
    }
}

/// `a:lerp(b, t)` — `a + (b - a) * t`; any dimension, `t` unclamped.
pub fn lerp<'l>(
    _: &mut VM<'l>,
    _: &Mutation<'l>,
    (a, b, t): (Value<'l>, Value<'l>, Value<'l>),
) -> InnerResult<'l> {
    let t = num("lerp", 3, &t)?;
    match (a, b) {
        (Value::Vec2(a), Value::Vec2(b)) => Ok(Value::Vec2(Vec2(a.lerp(b.0, t)))),
        (Value::Vec3(a), Value::Vec3(b)) => Ok(Value::Vec3(Vec3(a.lerp(b.0, t)))),
        (Value::Vec4(a), Value::Vec4(b)) => Ok(Value::Vec4(Vec4(a.lerp(b.0, t)))),
        (Value::Vec2(_) | Value::Vec3(_) | Value::Vec4(_), _) => Err(bad_other("lerp")),
        _ => Err(bad_self("lerp")),
    }
}

// ---- rays -----------------------------------------------------------------
// A ray is an origin `o` and a direction `d`, both vec3; nothing allocates. Each
// test returns `t`, the distance along the ray to the first place it crosses the
// surface at or ahead of `o` (`o + d * t` is the point; `t` is in units of `d`,
// so world distance when `d` is unit length), or nil when it never does. A ray
// that starts inside a sphere or box reports where it leaves.

fn v3(name: &str, i: usize, v: &Value<'_>) -> Result<glam::Vec3, SiltError> {
    match v {
        Value::Vec3(v) => Ok(v.0),
        other => Err(SiltError::Custom(format!(
            "bad argument #{i} to '{name}' (vec3 expected, got {})",
            other.type_name()
        ))),
    }
}

fn num(name: &str, i: usize, v: &Value<'_>) -> Result<f32, SiltError> {
    match v {
        Value::Number(n) => Ok(*n as f32),
        Value::Integer(n) => Ok(*n as f32),
        other => Err(SiltError::Custom(format!(
            "bad argument #{i} to '{name}' (number expected, got {})",
            other.type_name()
        ))),
    }
}

fn hit<'l>(t: Option<f32>) -> InnerResult<'l> {
    Ok(match t {
        Some(t) if t.is_finite() => Value::Number(t as f64),
        _ => Value::Nil,
    })
}

/// The nearer non-negative of two crossings `near <= far`, if either is.
fn ahead(near: f32, far: f32) -> Option<f32> {
    if near >= 0.0 {
        Some(near)
    } else if far >= 0.0 {
        Some(far)
    } else {
        None
    }
}

/// `vec.ray_plane(o, d, n, p)` — the plane through point `p` with normal `n`
/// (either side). Nil when the ray runs parallel to it or points away.
pub fn ray_plane<'l>(
    _: &mut VM<'l>,
    _: &Mutation<'l>,
    (o, d, n, p): (Value<'l>, Value<'l>, Value<'l>, Value<'l>),
) -> InnerResult<'l> {
    const F: &str = "ray_plane";
    let (o, d, n, p) = (v3(F, 1, &o)?, v3(F, 2, &d)?, v3(F, 3, &n)?, v3(F, 4, &p)?);
    let denom = n.dot(d);
    if denom == 0.0 {
        return hit(None);
    }
    let t = n.dot(p - o) / denom;
    hit((t >= 0.0).then_some(t))
}

/// `vec.ray_sphere(o, d, c, r)` — the sphere at centre `c` with radius `r`.
pub fn ray_sphere<'l>(
    _: &mut VM<'l>,
    _: &Mutation<'l>,
    (o, d, c, r): (Value<'l>, Value<'l>, Value<'l>, Value<'l>),
) -> InnerResult<'l> {
    const F: &str = "ray_sphere";
    let (o, d, c, r) = (v3(F, 1, &o)?, v3(F, 2, &d)?, v3(F, 3, &c)?, num(F, 4, &r)?);
    // |o + d t - c|² = r²  →  a t² + 2 b t + k = 0
    let a = d.length_squared();
    if a == 0.0 {
        return hit(None);
    }
    let oc = o - c;
    let b = oc.dot(d);
    let k = oc.length_squared() - r * r;
    let disc = b * b - a * k;
    if disc < 0.0 {
        return hit(None);
    }
    let s = disc.sqrt();
    hit(ahead((-b - s) / a, (-b + s) / a))
}

/// `vec.ray_box(o, d, lo, hi)` — the axis-aligned box spanning corners `lo`
/// and `hi` (slab test).
pub fn ray_box<'l>(
    _: &mut VM<'l>,
    _: &Mutation<'l>,
    (o, d, lo, hi): (Value<'l>, Value<'l>, Value<'l>, Value<'l>),
) -> InnerResult<'l> {
    const F: &str = "ray_box";
    let (o, d, lo, hi) = (v3(F, 1, &o)?, v3(F, 2, &d)?, v3(F, 3, &lo)?, v3(F, 4, &hi)?);
    let (lo, hi) = (lo.min(hi), lo.max(hi));
    let mut near = f32::NEG_INFINITY;
    let mut far = f32::INFINITY;
    for axis in 0..3 {
        let (o, d, lo, hi) = (o[axis], d[axis], lo[axis], hi[axis]);
        if d == 0.0 {
            // parallel to this slab: inside it or never
            if o < lo || o > hi {
                return hit(None);
            }
            continue;
        }
        let (t1, t2) = ((lo - o) / d, (hi - o) / d);
        near = near.max(t1.min(t2));
        far = far.min(t1.max(t2));
    }
    if near > far {
        return hit(None);
    }
    hit(ahead(near, far))
}

/// `vec.ray_triangle(o, d, a, b, c)` — the triangle with corners `a`, `b`, `c`,
/// from either side (Möller–Trumbore).
pub fn ray_triangle<'l>(
    _: &mut VM<'l>,
    _: &Mutation<'l>,
    (o, d, a, b, c): (Value<'l>, Value<'l>, Value<'l>, Value<'l>, Value<'l>),
) -> InnerResult<'l> {
    const F: &str = "ray_triangle";
    let (o, d) = (v3(F, 1, &o)?, v3(F, 2, &d)?);
    let (a, b, c) = (v3(F, 3, &a)?, v3(F, 4, &b)?, v3(F, 5, &c)?);
    let (e1, e2) = (b - a, c - a);
    let p = d.cross(e2);
    let det = e1.dot(p);
    // parallel to the triangle's plane (or a degenerate triangle), relative to scale
    if det.abs() <= f32::EPSILON * e1.length() * e2.length() * d.length() {
        return hit(None);
    }
    let inv = 1.0 / det;
    let s = o - a;
    let u = s.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return hit(None);
    }
    let q = s.cross(e1);
    let v = d.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return hit(None);
    }
    let t = e2.dot(q) * inv;
    hit((t >= 0.0).then_some(t))
}
