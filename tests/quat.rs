//! `quat` value type (`vector` feature). Run with `--features vector`.
#![cfg(feature = "vector")]

use silt_lua::gc_arena::Mutation;
use silt_lua::glam;
use silt_lua::userdata::{InnerResult, UserData, UserDataFields};
use silt_lua::{simple, Compiler, ExVal, Lua, VM};

fn num(src: &str) -> f64 {
    match simple(src) {
        ExVal::Number(n) => n,
        ExVal::Integer(i) => i as f64,
        other => panic!("expected a number from {src:?}, got {other:?}"),
    }
}

fn str_of(src: &str) -> String {
    match simple(src) {
        ExVal::String(s) => s,
        other => panic!("expected a string from {src:?}, got {other:?}"),
    }
}

fn truthy(src: &str) {
    match simple(src) {
        ExVal::Bool(true) => {}
        other => panic!("expected true from {src:?}, got {other:?}"),
    }
}

fn err_of(src: &str) -> String {
    let mut vm = Lua::new_with_standard();
    let mut compiler = Compiler::new();
    match vm.run(None, src, &mut compiler) {
        Ok(v) => panic!("expected an error from {src:?}, got {v:?}"),
        Err(e) => e.to_string(),
    }
}

const EPS: f64 = 1e-5;

/// Helpers shared by the scripts: approximate equality of numbers and vec3s.
const PRELUDE: &str = "
local function near(a, b) return math.abs(a - b) < 0.0001 end
local function vnear(a, b) return (a - b):length() < 0.0001 end
local X, Y, Z = vec3(1, 0, 0), vec3(0, 1, 0), vec3(0, 0, 1)
";

fn check(body: &str) {
    truthy(&format!("{PRELUDE}{body}"));
}

#[test]
fn construct_fields_and_type() {
    assert_eq!(num("local q = quat(1, 2, 3, 4) return q.x"), 1.0);
    assert_eq!(num("local q = quat(1, 2, 3, 4) return q.y"), 2.0);
    assert_eq!(num("local q = quat(1, 2, 3, 4) return q.z"), 3.0);
    assert_eq!(num("local q = quat(1, 2, 3, 4) return q.w"), 4.0);
    assert_eq!(str_of("return type(quat())"), "quat");
    assert_eq!(str_of("return tostring(quat(1, 2, 3, 4))"), "quat(1, 2, 3, 4)");
}

#[test]
fn no_args_is_identity() {
    truthy("return quat() == quat(0, 0, 0, 1)");
    check("return vnear(quat() * vec3(1, 2, 3), vec3(1, 2, 3))");
}

#[test]
fn fields_are_read_only() {
    let e = err_of("local q = quat() q.x = 1");
    assert!(e.contains("read-only"), "{e}");
    let e = err_of("local q = quat() return q.nope");
    assert!(e.contains("not a field of quat"), "{e}");
}

#[test]
fn equality_and_negation() {
    truthy("return quat(1, 2, 3, 4) == quat(1, 2, 3, 4)");
    truthy("return quat(1, 2, 3, 4) ~= quat(1, 2, 3, 5)");
    truthy("return -quat(1, -2, 3, -4) == quat(-1, 2, -3, 4)");
    truthy("return quat() ~= vec4(0, 0, 0, 1)");
}

#[test]
fn axis_angle_rotates_right_handed() {
    // +90° about Z takes X to Y; about Y takes Z to X; about X takes Y to Z.
    check("return vnear(quat.axis(Z, math.pi / 2) * X, Y)");
    check("return vnear(quat.axis(Y, math.pi / 2) * Z, X)");
    check("return vnear(quat.axis(X, math.pi / 2) * Y, Z)");
    // the axis is normalized for the caller
    check("return vnear(quat.axis(vec3(0, 0, 10), math.pi / 2) * X, Y)");
    truthy("return quat.axis(vec3(0, 0, 0), 1) == quat()");
}

#[test]
fn multiply_is_hamilton_product() {
    // a * b applies b first, then a — and is not component-wise.
    check(
        "local a, b = quat.axis(Z, math.pi / 2), quat.axis(X, math.pi / 2)
         return vnear((a * b) * Y, a * (b * Y)) and vnear((a * b) * Y, Z)",
    );
    check(
        "local a, b = quat.axis(Z, math.pi / 2), quat.axis(X, math.pi / 2)
         return not vnear((b * a) * Y, (a * b) * Y)",
    );
    truthy("return quat(0, 0, 0, 2) * quat(0, 0, 0, 3) == quat(0, 0, 0, 6)");
    // i * j = k
    truthy("return quat(1, 0, 0, 0) * quat(0, 1, 0, 0) == quat(0, 0, 1, 0)");
}

#[test]
fn compound_multiply() {
    check("local q = quat() q *= quat.axis(Z, math.pi / 2) return vnear(q * X, Y)");
}

#[test]
fn other_arithmetic_is_an_error() {
    for src in [
        "return quat() + quat()",
        "return quat() - quat()",
        "return quat() / quat()",
        "return quat() * 2",
        "return 2 * quat()",
        "return quat() * vec2(1, 2)",
        "return vec3(1, 2, 3) * quat()",
        "return quat() / 2",
        "return quat() + 1",
        "return quat() < quat()",
    ] {
        let e = err_of(src);
        assert!(e.contains("quat"), "{src}: {e}");
    }
}

#[test]
fn inverse_normalize_length_dot() {
    check(
        "local q = quat.axis(vec3(1, 2, 3), 0.7)
         return vnear((q * q:inverse()) * vec3(4, 5, 6), vec3(4, 5, 6))
            and vnear(q:inverse() * (q * vec3(4, 5, 6)), vec3(4, 5, 6))",
    );
    assert!((num("return quat(0, 0, 0, 2):length()") - 2.0).abs() < EPS);
    assert!((num("return quat(0, 3, 0, 4):normalize():length()") - 1.0).abs() < EPS);
    assert!((num("return quat(1, 2, 3, 4):dot(quat(5, 6, 7, 8))") - 70.0).abs() < EPS);
}

#[test]
fn axis_and_angle() {
    assert!((num("return quat.axis(vec3(0, 0, 1), 1.25):angle()") - 1.25).abs() < EPS);
    check("return vnear(quat.axis(vec3(0, 3, 0), 1.25):axis(), Y)");
}

#[test]
fn slerp_and_lerp() {
    check(
        "local a, b = quat(), quat.axis(Z, math.pi / 2)
         local h = a:slerp(b, 0.5)
         return near(h:angle(), math.pi / 4) and vnear(h:axis(), Z)
            and vnear(a:slerp(b, 0) * X, X) and vnear(a:slerp(b, 1) * X, Y)",
    );
    check(
        "local a, b = quat(), quat.axis(Z, math.pi / 2)
         local h = a:lerp(b, 0.5)
         return near(h:length(), 1) and near(h:angle(), math.pi / 4)",
    );
}

#[test]
fn euler_is_xyz_order() {
    check(
        "local q = quat.euler(0.3, -0.4, 0.5)
         local r = quat.axis(X, 0.3) * quat.axis(Y, -0.4) * quat.axis(Z, 0.5)
         return vnear(q * vec3(1, 2, 3), r * vec3(1, 2, 3))",
    );
    check(
        "local x, y, z = quat.euler(0.3, -0.4, 0.5):euler()
         return near(x, 0.3) and near(y, -0.4) and near(z, 0.5)",
    );
    assert!((num("local x, y, z = quat.axis(vec3(0, 1, 0), 1):euler() return y") - 1.0).abs() < EPS);
}

#[test]
fn between_is_shortest_arc() {
    check("return vnear(quat.between(X, Y) * X, Y)");
    check("return near(quat.between(X, Y):angle(), math.pi / 2)");
    // inputs need not be unit length
    check("return vnear(quat.between(vec3(5, 0, 0), vec3(0, 0, 2)) * X, Z)");
    check("return vnear(quat.between(X, X) * vec3(1, 2, 3), vec3(1, 2, 3))");
}

#[test]
fn look_maps_z_to_dir_and_y_towards_up() {
    // +Z -> dir
    check("local q = quat.look(vec3(3, 0, 0), Y) return vnear(q * Z, X)");
    // +Y stays up when up is perpendicular to dir, and +X = up x dir
    check("local q = quat.look(X, Y) return vnear(q * Y, Y) and vnear(q * X, vec3(0, 0, -1))");
    // looking along +Z with Y up is the identity
    check("local q = quat.look(Z, Y) return vnear(q * vec3(1, 2, 3), vec3(1, 2, 3))");
    // up is only a hint: +Y lands in the dir/up plane, on up's side
    check(
        "local d = vec3(1, 1, 0):normalize()
         local q = quat.look(d, Y)
         local y = q * Y
         return vnear(q * Z, d) and y.y > 0 and near(y:dot(d), 0) and near(y.z, 0)",
    );
    // up defaults to +Y; a parallel up still yields a valid rotation onto dir
    check("return quat.look(X) == quat.look(X, Y)");
    check("local q = quat.look(Y, Y) return vnear(q * Z, Y) and near(q:length(), 1)");
}

#[test]
fn with_component() {
    truthy("return quat(1, 2, 3, 4):with_x(9) == quat(9, 2, 3, 4)");
    truthy("return quat(1, 2, 3, 4):with_y(9) == quat(1, 9, 3, 4)");
    truthy("return quat(1, 2, 3, 4):with_z(9) == quat(1, 2, 9, 4)");
    truthy("return quat(1, 2, 3, 4):with_w(9) == quat(1, 2, 3, 9)");
}

#[test]
fn bad_arguments_are_errors() {
    assert!(err_of("return quat.axis(1, 2)").contains("vec3 expected"));
    assert!(err_of("return quat(1, 2)").contains("number expected"));
    assert!(err_of("return vec3(1, 2, 3):inverse()").contains("quat expected"));
    assert!(err_of("return quat():slerp(vec4(0, 0, 0, 1), 0.5)").contains("quat expected"));
    assert!(err_of("return quat():cross(quat())").contains("vec3 expected"));
}

// ---- Rust interop: glam::Quat <-> Value through userdata fields --------------

struct Body {
    rot: glam::Quat,
}

impl UserData for Body {
    fn type_name() -> &'static str {
        "Body"
    }
    fn get_id(&self) -> usize {
        1
    }
    fn add_fields<'gc, F: UserDataFields<'gc, Self>>(fields: &mut F) {
        fields.add_field_method_get("rot", |_, _, b| Ok(b.rot));
        fields.add_field_method_set("rot", |_, _, b, q: glam::Quat| {
            b.rot = q;
            Ok(())
        });
    }
}

fn make_body<'gc>(vm: &mut VM<'gc>, mc: &Mutation<'gc>, _: ()) -> InnerResult<'gc> {
    Ok(vm.create_userdata(mc, Body { rot: glam::Quat::IDENTITY }))
}

#[test]
fn glam_quat_round_trips_through_userdata_fields() {
    let mut vm = Lua::new_with_standard();
    vm.enter(|vm, mc| vm.register_native_function(mc, "body", make_body));
    let mut compiler = Compiler::new();
    let out = vm
        .run(
            None,
            "local b = body()
             b.rot = b.rot * quat.axis(vec3(0, 0, 1), math.pi / 2)
             b.rot *= quat.axis(vec3(0, 0, 1), math.pi / 2)
             local v = b.rot * vec3(1, 0, 0)
             return v.x",
            &mut compiler,
        )
        .expect("script runs");
    match out {
        ExVal::Number(n) => assert!((n + 1.0).abs() < EPS, "{n}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn constructors_live_on_the_quat_table() {
    // `quat` is a table with `__call`, so it is both a namespace and a constructor
    str_of("return type(quat)").eq("table").then_some(()).expect("quat is a table");
    truthy("return quat() == quat(0, 0, 0, 1)");
    truthy("return quat.axis(vec3(0, 1, 0), 0) == quat()");
    truthy("local q = quat.euler(0.1, 0.2, 0.3) local x, y, z = q:euler() return math.abs(y - 0.2) < 1e-5");
    truthy("return (quat.between(vec3(1, 0, 0), vec3(0, 1, 0)) * vec3(1, 0, 0)):distance(vec3(0, 1, 0)) < 1e-5");
    truthy("return (quat.look(vec3(1, 0, 0)) * vec3(0, 0, 1)):distance(vec3(1, 0, 0)) < 1e-5");
    // the old global names are gone
    truthy("return quat_axis == nil and quat_look == nil");
    // errors name the function as it is written
    assert!(err_of("return quat.axis(1, 2)").contains("'quat.axis'"));
    // passing the constructor around works too
    truthy("local make = quat return make(0, 0, 0, 1) == quat()");
}
