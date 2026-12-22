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
use crate::vec::{Quat, Vec2, Vec3, Vec4};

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
        Value::Quat(q) => q.length(),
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
        Value::Quat(q) => q.length_squared(),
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
        Value::Quat(q) => Ok(Value::Quat(Quat(q.normalize()))),
        _ => Err(bad_self("normalize")),
    }
}

/// `v:dot(w)` — dot product; both operands must be the same dimension.
pub fn dot<'l>(_: &mut VM<'l>, _: &Mutation<'l>, (a, b): (Value<'l>, Value<'l>)) -> InnerResult<'l> {
    let n = match (a, b) {
        (Value::Vec2(a), Value::Vec2(b)) => a.dot(b.0),
        (Value::Vec3(a), Value::Vec3(b)) => a.dot(b.0),
        (Value::Vec4(a), Value::Vec4(b)) => a.dot(b.0),
        (Value::Quat(a), Value::Quat(b)) => a.dot(b.0),
        (Value::Vec2(_) | Value::Vec3(_) | Value::Vec4(_) | Value::Quat(_), _) => {
            return Err(bad_other("dot"))
        }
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

// ---- more vector methods ---------------------------------------------------

fn num_opt(v: &Value<'_>) -> Option<f32> {
    match v {
        Value::Number(n) => Some(*n as f32),
        Value::Integer(i) => Some(*i as f32),
        _ => None,
    }
}

fn bad_number(name: &str, arg: usize) -> SiltError {
    SiltError::Custom(format!("bad argument #{arg} to '{name}' (number expected)"))
}

/// `a:lerp(b, t)` — `a + (b - a) * t`; any dimension, `t` unclamped. On quats
/// this is a normalized lerp (see `slerp` for constant angular speed).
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
        (Value::Quat(a), Value::Quat(b)) => Ok(Value::Quat(Quat(a.lerp(b.0, t)))),
        (Value::Vec2(_) | Value::Vec3(_) | Value::Vec4(_) | Value::Quat(_), _) => {
            Err(bad_other("lerp"))
        }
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

/// A method taking one same-dimension vector and returning a vector, per component.
macro_rules! vec_binary {
    ($(#[$doc:meta])* $name:ident, $lua_name:expr, |$a:ident, $b:ident| $body:expr) => {
        $(#[$doc])*
        pub fn $name<'l>(
            _: &mut VM<'l>,
            _: &Mutation<'l>,
            (a, b): (Value<'l>, Value<'l>),
        ) -> InnerResult<'l> {
            match (a, b) {
                (Value::Vec2(a), Value::Vec2(b)) => {
                    let ($a, $b) = (a.0, b.0);
                    Ok(Value::Vec2(Vec2($body)))
                }
                (Value::Vec3(a), Value::Vec3(b)) => {
                    let ($a, $b) = (a.0, b.0);
                    Ok(Value::Vec3(Vec3($body)))
                }
                (Value::Vec4(a), Value::Vec4(b)) => {
                    let ($a, $b) = (a.0, b.0);
                    Ok(Value::Vec4(Vec4($body)))
                }
                (Value::Vec2(_) | Value::Vec3(_) | Value::Vec4(_), _) => Err(bad_other($lua_name)),
                _ => Err(bad_self($lua_name)),
            }
        }
    };
}

/// A method taking no arguments and returning a vector.
macro_rules! vec_unary {
    ($(#[$doc:meta])* $name:ident, $lua_name:expr, |$a:ident| $body:expr) => {
        $(#[$doc])*
        pub fn $name<'l>(_: &mut VM<'l>, _: &Mutation<'l>, v: Value<'l>) -> InnerResult<'l> {
            match v {
                Value::Vec2(a) => {
                    let $a = a.0;
                    Ok(Value::Vec2(Vec2($body)))
                }
                Value::Vec3(a) => {
                    let $a = a.0;
                    Ok(Value::Vec3(Vec3($body)))
                }
                Value::Vec4(a) => {
                    let $a = a.0;
                    Ok(Value::Vec4(Vec4($body)))
                }
                _ => Err(bad_self($lua_name)),
            }
        }
    };
}

vec_binary!(
    /// `v:min(w)` — component-wise minimum.
    min, "min", |a, b| a.min(b)
);
vec_binary!(
    /// `v:max(w)` — component-wise maximum.
    max, "max", |a, b| a.max(b)
);
vec_binary!(
    /// `v:project(w)` — the projection of `v` onto `w` (the part of `v` along `w`).
    project, "project", |a, b| b * (a.dot(b) / b.dot(b))
);
vec_unary!(
    /// `v:abs()` — component-wise absolute value.
    abs, "abs", |a| a.abs()
);
vec_unary!(
    /// `v:floor()` — component-wise floor (the components stay floats).
    floor, "floor", |a| a.floor()
);

/// `v:clamp(lo, hi)` — component-wise clamp; each bound is a same-dimension vector or
/// a number applied to every component.
pub fn clamp<'l>(
    _: &mut VM<'l>,
    _: &Mutation<'l>,
    (v, lo, hi): (Value<'l>, Value<'l>, Value<'l>),
) -> InnerResult<'l> {
    fn bad_bound(arg: usize) -> SiltError {
        SiltError::Custom(format!(
            "bad argument #{arg} to 'clamp' (number or same-dimension vector expected)"
        ))
    }
    macro_rules! bound {
        ($b:expr, $variant:ident, $glam:ty, $arg:expr) => {
            match $b {
                Value::$variant(b) => b.0,
                ref other => <$glam>::splat(num_opt(other).ok_or_else(|| bad_bound($arg))?),
            }
        };
    }
    // max-then-min rather than glam's `clamp`, which asserts `lo <= hi`
    match v {
        Value::Vec2(v) => {
            let (lo, hi) = (bound!(lo, Vec2, glam::Vec2, 2), bound!(hi, Vec2, glam::Vec2, 3));
            Ok(Value::Vec2(Vec2(v.0.max(lo).min(hi))))
        }
        Value::Vec3(v) => {
            let (lo, hi) = (bound!(lo, Vec3, glam::Vec3, 2), bound!(hi, Vec3, glam::Vec3, 3));
            Ok(Value::Vec3(Vec3(v.0.max(lo).min(hi))))
        }
        Value::Vec4(v) => {
            let (lo, hi) = (bound!(lo, Vec4, glam::Vec4, 2), bound!(hi, Vec4, glam::Vec4, 3));
            Ok(Value::Vec4(Vec4(v.0.max(lo).min(hi))))
        }
        _ => Err(bad_self("clamp")),
    }
}

/// `v:angle(w)` — the unsigned angle between two vectors, in radians (`0..=pi`).
/// `q:angle()` — a quat's rotation angle in radians.
pub fn angle<'l>(_: &mut VM<'l>, _: &Mutation<'l>, (a, b): (Value<'l>, Value<'l>)) -> InnerResult<'l> {
    fn between(dot: f32, la: f32, lb: f32) -> f32 {
        (dot / (la * lb)).clamp(-1.0, 1.0).acos()
    }
    let n = match (a, b) {
        (Value::Vec2(a), Value::Vec2(b)) => between(a.dot(b.0), a.length(), b.length()),
        (Value::Vec3(a), Value::Vec3(b)) => between(a.dot(b.0), a.length(), b.length()),
        (Value::Vec4(a), Value::Vec4(b)) => between(a.dot(b.0), a.length(), b.length()),
        (Value::Quat(q), _) => q.to_axis_angle().1,
        (Value::Vec2(_) | Value::Vec3(_) | Value::Vec4(_), _) => return Err(bad_other("angle")),
        _ => return Err(bad_self("angle")),
    };
    Ok(Value::Number(n as f64))
}

/// `v:with_x(n)` … `v:with_w(n)` — a copy of the vector (or quat) with one component
/// replaced. Vectors are immutable values, so this is how a single component is "set".
macro_rules! with_component {
    ($name:ident, $lua_name:expr, $field:ident, [$($variant:ident),*]) => {
        pub fn $name<'l>(
            _: &mut VM<'l>,
            _: &Mutation<'l>,
            (v, n): (Value<'l>, Value<'l>),
        ) -> InnerResult<'l> {
            let n = num_opt(&n).ok_or_else(|| bad_number($lua_name, 2))?;
            match v {
                $(Value::$variant(mut v) => {
                    v.0.$field = n;
                    Ok(Value::$variant(v))
                })*
                other => Err(SiltError::Custom(format!(
                    "bad argument #1 to '{}' ({} has no '{}' component)",
                    $lua_name,
                    other.type_name(),
                    stringify!($field)
                ))),
            }
        }
    };
}
with_component!(with_x, "with_x", x, [Vec2, Vec3, Vec4, Quat]);
with_component!(with_y, "with_y", y, [Vec2, Vec3, Vec4, Quat]);
with_component!(with_z, "with_z", z, [Vec3, Vec4, Quat]);
with_component!(with_w, "with_w", w, [Vec4, Quat]);

// ---- quaternions -----------------------------------------------------------
// Constructors are globals; methods live in the same `vec` table as the vector ones
// (`normalize`, `dot`, `length`, `lerp`, `angle`, `with_*` accept either kind).

fn want_vec3(v: &Value<'_>, name: &str, arg: usize) -> Result<glam::Vec3, SiltError> {
    match v {
        Value::Vec3(v) => Ok(v.0),
        _ => Err(SiltError::Custom(format!("bad argument #{arg} to '{name}' (vec3 expected)"))),
    }
}

fn want_quat(v: &Value<'_>, name: &str, arg: usize) -> Result<glam::Quat, SiltError> {
    match v {
        Value::Quat(q) => Ok(q.0),
        _ => Err(SiltError::Custom(format!("bad argument #{arg} to '{name}' (quat expected)"))),
    }
}

/// `quat(x, y, z, w)` — a quaternion from its raw components (not normalized).
/// `quat()` with no arguments is the identity rotation `quat(0, 0, 0, 1)`.
pub fn quat<'l>(
    _: &mut VM<'l>,
    _: &Mutation<'l>,
    (x, y, z, w): (Value<'l>, Value<'l>, Value<'l>, Value<'l>),
) -> InnerResult<'l> {
    if let (Value::Nil, Value::Nil, Value::Nil, Value::Nil) = (&x, &y, &z, &w) {
        return Ok(Value::Quat(Quat(glam::Quat::IDENTITY)));
    }
    let c = |v: &Value<'l>, arg| num_opt(v).ok_or_else(|| bad_number("quat", arg));
    Ok(Value::Quat(Quat::new(c(&x, 1)?, c(&y, 2)?, c(&z, 3)?, c(&w, 4)?)))
}

/// `quat(x, y, z, w)` through the `quat` table's `__call`: the table itself
/// comes first and is ignored.
pub fn quat_call<'l>(
    vm: &mut VM<'l>,
    mc: &Mutation<'l>,
    (_quat, x, y, z, w): (Value<'l>, Value<'l>, Value<'l>, Value<'l>, Value<'l>),
) -> InnerResult<'l> {
    quat(vm, mc, (x, y, z, w))
}

/// `quat.axis(axis, angle)` — rotation of `angle` radians about `axis` (right-handed;
/// the axis is normalized for you). A zero axis gives the identity.
pub fn quat_axis<'l>(
    _: &mut VM<'l>,
    _: &Mutation<'l>,
    (axis, angle): (Value<'l>, Value<'l>),
) -> InnerResult<'l> {
    let axis = want_vec3(&axis, "quat.axis", 1)?.normalize_or_zero();
    let angle = num_opt(&angle).ok_or_else(|| bad_number("quat.axis", 2))?;
    Ok(Value::Quat(Quat(if axis == glam::Vec3::ZERO {
        glam::Quat::IDENTITY
    } else {
        glam::Quat::from_axis_angle(axis, angle)
    })))
}

/// `quat.euler(x, y, z)` — from Euler angles in radians, XYZ order: equal to
/// `quat.axis(X, x) * quat.axis(Y, y) * quat.axis(Z, z)`. Inverse of `q:euler()`.
pub fn quat_euler<'l>(
    _: &mut VM<'l>,
    _: &Mutation<'l>,
    (x, y, z): (Value<'l>, Value<'l>, Value<'l>),
) -> InnerResult<'l> {
    let c = |v: &Value<'l>, arg| num_opt(v).ok_or_else(|| bad_number("quat.euler", arg));
    Ok(Value::Quat(Quat(glam::Quat::from_euler(
        glam::EulerRot::XYZ,
        c(&x, 1)?,
        c(&y, 2)?,
        c(&z, 3)?,
    ))))
}

/// `quat.between(a, b)` — the shortest-arc rotation taking direction `a` to direction
/// `b` (neither needs to be unit length). A zero vector gives the identity.
pub fn quat_between<'l>(
    _: &mut VM<'l>,
    _: &Mutation<'l>,
    (a, b): (Value<'l>, Value<'l>),
) -> InnerResult<'l> {
    let a = want_vec3(&a, "quat.between", 1)?.normalize_or_zero();
    let b = want_vec3(&b, "quat.between", 2)?.normalize_or_zero();
    Ok(Value::Quat(Quat(if a == glam::Vec3::ZERO || b == glam::Vec3::ZERO {
        glam::Quat::IDENTITY
    } else {
        glam::Quat::from_rotation_arc(a, b)
    })))
}

/// `quat.look(dir, up)` — the rotation that maps local +Z onto `dir`, with local +Y as
/// close to `up` as that allows (and local +X = `up × dir`, a right-handed basis).
/// `up` defaults to `vec3(0, 1, 0)`; when `up` is parallel to `dir` an arbitrary
/// perpendicular is used instead. A zero `dir` gives the identity.
pub fn quat_look<'l>(
    _: &mut VM<'l>,
    _: &Mutation<'l>,
    (dir, up): (Value<'l>, Value<'l>),
) -> InnerResult<'l> {
    let f = want_vec3(&dir, "quat.look", 1)?.normalize_or_zero();
    let up = match up {
        Value::Nil => glam::Vec3::Y,
        ref v => want_vec3(v, "quat.look", 2)?,
    };
    if f == glam::Vec3::ZERO {
        return Ok(Value::Quat(Quat(glam::Quat::IDENTITY)));
    }
    let mut r = up.cross(f).normalize_or_zero();
    if r == glam::Vec3::ZERO {
        r = f.any_orthonormal_vector();
    }
    let u = f.cross(r);
    Ok(Value::Quat(Quat(glam::Quat::from_mat3(&glam::Mat3::from_cols(r, u, f)))))
}

/// `q:inverse()` — the opposite rotation (`q * q:inverse()` is the identity). `q` is
/// assumed to be unit length, as every `quat_*` constructor produces.
pub fn inverse<'l>(_: &mut VM<'l>, _: &Mutation<'l>, q: Value<'l>) -> InnerResult<'l> {
    Ok(Value::Quat(Quat(want_quat(&q, "inverse", 1)?.conjugate())))
}

/// `q:slerp(r, t)` — spherical interpolation along the shortest arc; `t = 0` gives `q`.
pub fn slerp<'l>(
    _: &mut VM<'l>,
    _: &Mutation<'l>,
    (a, b, t): (Value<'l>, Value<'l>, Value<'l>),
) -> InnerResult<'l> {
    let a = want_quat(&a, "slerp", 1)?;
    let b = want_quat(&b, "slerp", 2)?;
    let t = num_opt(&t).ok_or_else(|| bad_number("slerp", 3))?;
    Ok(Value::Quat(Quat(a.slerp(b, t))))
}

/// `q:euler()` — three numbers `x, y, z`: the XYZ Euler angles in radians, such that
/// `quat.euler(q:euler())` is the same rotation.
pub fn euler<'l>(
    _: &mut VM<'l>,
    _: &Mutation<'l>,
    q: Value<'l>,
) -> Result<(f64, f64, f64), SiltError> {
    let (x, y, z) = want_quat(&q, "euler", 1)?.to_euler(glam::EulerRot::XYZ);
    Ok((x as f64, y as f64, z as f64))
}

/// `q:axis()` — the unit rotation axis as a vec3 (`vec3(1, 0, 0)` for the identity).
pub fn axis<'l>(_: &mut VM<'l>, _: &Mutation<'l>, q: Value<'l>) -> InnerResult<'l> {
    Ok(Value::Vec3(Vec3(want_quat(&q, "axis", 1)?.to_axis_angle().0)))
}
