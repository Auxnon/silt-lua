//! Ray tests and `reflect`/`lerp` in the `vec` library (`vector` feature). A ray is
//! two vec3s, an origin and a direction; each test returns the distance `t` along
//! it, or nil.
#![cfg(feature = "vector")]

use silt_lua::{Compiler, ExVal, Lua};

fn run(src: &str) -> Result<ExVal, String> {
    Lua::new_with_standard()
        .run(None, src, &mut Compiler::new())
        .map_err(|e| e.to_string())
}

/// `t` from a ray test, or None for nil.
fn t(src: &str) -> Option<f64> {
    match run(src) {
        Ok(ExVal::Number(n)) => Some(n),
        Ok(ExVal::Integer(i)) => Some(i as f64),
        Ok(ExVal::Nil) => None,
        other => panic!("{src}: {other:?}"),
    }
}

fn near(got: Option<f64>, want: f64) {
    let got = got.unwrap_or_else(|| panic!("expected a hit at {want}, got nil"));
    assert!((got - want).abs() < 1e-4, "got {got}, want {want}");
}

const DOWN: &str = "local o, d = vec3(0, 10, 0), vec3(0, -1, 0) ";

#[test]
fn plane() {
    near(t(&format!("{DOWN} return vec.ray_plane(o, d, vec3(0, 1, 0), vec3(5, 2, 5))")), 8.0);
    // either side of the plane, and the method form
    near(t(&format!("{DOWN} return o:ray_plane(d, vec3(0, -1, 0), vec3(0, 0, 0))")), 10.0);
    // t is in units of d
    near(t("return vec.ray_plane(vec3(0, 10, 0), vec3(0, -2, 0), vec3(0, 1, 0), vec3(0, 0, 0))"), 5.0);
    // behind, and parallel
    assert_eq!(t(&format!("{DOWN} return vec.ray_plane(o, d, vec3(0, 1, 0), vec3(0, 20, 0))")), None);
    assert_eq!(t(&format!("{DOWN} return vec.ray_plane(o, d, vec3(1, 0, 0), vec3(3, 0, 0))")), None);
}

#[test]
fn sphere() {
    near(t(&format!("{DOWN} return vec.ray_sphere(o, d, vec3(0, 0, 0), 2)")), 8.0);
    // grazing the edge
    near(t(&format!("{DOWN} return vec.ray_sphere(o, d, vec3(2, 0, 0), 2)")), 10.0);
    assert_eq!(t(&format!("{DOWN} return vec.ray_sphere(o, d, vec3(3, 0, 0), 2)")), None);
    // inside: where it leaves
    near(t("return vec.ray_sphere(vec3(0, 0, 0), vec3(1, 0, 0), vec3(0, 0, 0), 3)"), 3.0);
    // entirely behind
    assert_eq!(t(&format!("{DOWN} return vec.ray_sphere(o, d, vec3(0, 20, 0), 2)")), None);
}

#[test]
fn axis_aligned_box() {
    let lohi = "vec3(-1, 0, -1), vec3(1, 2, 1)";
    near(t(&format!("{DOWN} return vec.ray_box(o, d, {lohi})")), 8.0);
    // corners given in either order
    near(t(&format!("{DOWN} return vec.ray_box(o, d, vec3(1, 2, 1), vec3(-1, 0, -1))")), 8.0);
    // parallel to a slab and outside it
    assert_eq!(t(&format!("{DOWN} return vec.ray_box(vec3(5, 10, 0), d, {lohi})")), None);
    // diagonal entry through a face
    near(
        t(&format!("return vec.ray_box(vec3(-5, 1, 0), vec.normalize(vec3(1, 0, 0)), {lohi})")),
        4.0,
    );
    // inside: where it leaves
    near(t(&format!("return vec.ray_box(vec3(0, 1, 0), vec3(0, 1, 0), {lohi})")), 1.0);
    assert_eq!(t(&format!("return vec.ray_box(vec3(0, 5, 0), vec3(0, 1, 0), {lohi})")), None);
}

#[test]
fn triangle() {
    let tri = "vec3(-1, 0, -1), vec3(1, 0, -1), vec3(0, 0, 1)";
    near(t(&format!("{DOWN} return vec.ray_triangle(o, d, {tri})")), 10.0);
    // from below too
    near(t(&format!("return vec.ray_triangle(vec3(0, -4, 0), vec3(0, 1, 0), {tri})")), 4.0);
    // outside the edges, parallel, behind
    assert_eq!(t(&format!("{DOWN} return vec.ray_triangle(vec3(2, 10, 0), d, {tri})")), None);
    assert_eq!(t(&format!("return vec.ray_triangle(vec3(0, 1, 0), vec3(1, 0, 0), {tri})")), None);
    assert_eq!(t(&format!("return vec.ray_triangle(vec3(0, 1, 0), vec3(0, 1, 0), {tri})")), None);
}

#[test]
fn hit_point_from_t() {
    let got = run(&format!(
        "{DOWN} local s = vec.ray_sphere(o, d, vec3(0, 0, 0), 2) local p = o + d * s return p.y"
    ));
    assert_eq!(got, Ok(ExVal::Number(2.0)));
}

#[test]
fn bad_arguments_name_the_position() {
    let e = run("return vec.ray_sphere(vec3(0,0,0), vec3(1,0,0), 5, 1)").unwrap_err();
    assert!(e.contains("bad argument #3 to 'ray_sphere' (vec3 expected, got number)"), "{e}");
    let e = run("return vec.ray_sphere(vec3(0,0,0), vec3(1,0,0), vec3(0,0,0), 'x')").unwrap_err();
    assert!(e.contains("bad argument #4 to 'ray_sphere' (number expected"), "{e}");
    let e = run("return vec.ray_plane(vec2(0,0), vec3(1,0,0), vec3(0,1,0), vec3(0,0,0))").unwrap_err();
    assert!(e.contains("bad argument #1 to 'ray_plane'"), "{e}");
}

#[test]
fn reflect_and_lerp() {
    assert_eq!(
        run("local r = vec.reflect(vec3(1, -1, 0), vec3(0, 1, 0)) return r == vec3(1, 1, 0)"),
        Ok(ExVal::Bool(true))
    );
    assert_eq!(
        run("local r = vec2(3, -2):reflect(vec2(0, 1)) return r == vec2(3, 2)"),
        Ok(ExVal::Bool(true))
    );
    assert_eq!(
        run("return vec3(0, 0, 0):lerp(vec3(10, 20, 30), 0.5) == vec3(5, 10, 15)"),
        Ok(ExVal::Bool(true))
    );
    assert_eq!(
        run("return vec4(0, 0, 0, 0):lerp(vec4(1, 1, 1, 1), 2) == vec4(2, 2, 2, 2)"),
        Ok(ExVal::Bool(true))
    );
    assert!(run("return vec.reflect(vec4(1,0,0,0), vec4(0,1,0,0))").is_err());
    assert!(run("return vec.lerp(vec2(0,0), vec3(1,1,1), 0.5)").is_err());
}
