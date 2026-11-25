//! Multiple assignment where a target is a field or an index (`t.x, t.y = 1, 2`).

use silt_lua::{Compiler, ExVal, Lua};

fn run(src: &str) -> Result<ExVal, String> {
    let mut lua = Lua::new_with_standard();
    let mut comp = Compiler::new();
    lua.run(None, src, &mut comp).map_err(|e| e.to_string())
}
fn int(src: &str, want: i64) {
    assert_eq!(run(src), Ok(ExVal::Integer(want)), "{src}");
}
fn string(src: &str, want: &str) {
    assert_eq!(run(src), Ok(ExVal::String(want.to_string())), "{src}");
}

#[test]
fn two_fields() {
    int("local t = {} t.x, t.y = 1, 2 return t.x * 10 + t.y", 12);
}

#[test]
fn swap_two_indexes() {
    string(
        "local t = {'a', 'b', 'c'} local i, j = 1, 3 t[i], t[j] = t[j], t[i] return table.concat(t)",
        "cba",
    );
}

#[test]
fn swap_two_fields() {
    int("local t = {x = 1, y = 2} t.x, t.y = t.y, t.x return t.x * 10 + t.y", 21);
}

#[test]
fn mixed_local_and_field_targets() {
    int("local t = {} local a a, t.x = 1, 2 return a * 10 + t.x", 12);
    int("local t = {} local a t.x, a = 1, 2 return t.x * 10 + a", 12);
    int("local t = {} local a, b a, t.x, b = 1, 2, 3 return a * 100 + t.x * 10 + b", 123);
    int("local t = {} local a, b t.x, a, t.y, b = 1, 2, 3, 4 return t.x * 1000 + a * 100 + t.y * 10 + b", 1234);
}

#[test]
fn global_and_upvalue_targets() {
    int("local t = {} g, t.x = 1, 2 return g * 10 + t.x", 12);
    int(
        "local t = {} local u = 0
         local function f() u, t.x = 5, 6 end
         f() return u * 10 + t.x",
        56,
    );
    int(
        "local t = {}
         local function f() t.a, t.b = 5, 6 end
         f() return t.a * 10 + t.b",
        56,
    );
}

#[test]
fn nested_and_computed_targets() {
    int("local t = {a = {b = {}}} t.a.b.c, t.a.d = 1, 2 return t.a.b.c * 10 + t.a.d", 12);
    int("local t = {} local k = 'key' t[k], t[k .. '2'] = 1, 2 return t.key * 10 + t.key2", 12);
    int("local t = {{}, {}} t[1].v, t[2].v = 3, 4 return t[1].v * 10 + t[2].v", 34);
    int("local a, b = {}, {} a.v, b.v = 3, 4 return a.v * 10 + b.v", 34);
}

#[test]
fn three_way_rotation() {
    string(
        "local t = {'a', 'b', 'c'} t[1], t[2], t[3] = t[2], t[3], t[1] return table.concat(t)",
        "bca",
    );
}

#[test]
fn all_values_are_evaluated_before_any_assignment() {
    // the right-hand side reads the old values even though earlier targets alias them
    int("local t = {1, 2} t[1], t[2] = t[2], t[1] + t[2] return t[1] * 10 + t[2]", 23);
    int("local t = {x = 1} local a a, t.x = t.x, 5 return a * 10 + t.x", 15);
}

#[test]
fn target_operands_are_evaluated_before_the_values() {
    // `i` in the target `t[i]` is read before the assignment changes it (Lua manual 3.3.3)
    int("local t = {} local i = 1 i, t[i] = i + 1, 20 return (t[1] or 0) + (t[2] or 0) * 100 + i * 1000", 2020);
}

#[test]
fn fewer_values_than_targets_pads_with_nil() {
    assert_eq!(run("local t = {x = 1, y = 2} t.x, t.y = 5 return t.y"), Ok(ExVal::Nil));
    int("local t = {x = 1, y = 2} t.x, t.y = 5 return t.x", 5);
}

#[test]
fn more_values_than_targets_drops_the_extras() {
    int("local t = {} t.x, t.y = 1, 2, 3 return t.x * 10 + t.y", 12);
    int("local t = {} local n = 0 local function f() n = n + 1 return n end t.x, t.y = f(), f(), f() return n * 100 + t.x * 10 + t.y", 312);
}

#[test]
fn a_call_on_the_right_spreads_its_results() {
    int("local function two() return 7, 8 end local t = {} t.x, t.y = two() return t.x * 10 + t.y", 78);
    int("local function two() return 7, 8 end local t = {} t.a, t.b, t.c = 1, two() return t.a * 100 + t.b * 10 + t.c", 178);
    int("local t = {} t.x, t.y = table.unpack({4, 5}) return t.x * 10 + t.y", 45);
}

#[test]
fn inside_loops_and_functions_the_stack_stays_balanced() {
    int(
        "local t = {0, 0}
         local sum = 0
         for i = 1, 100 do
             local a = i
             t[1], t[2] = t[2] + a, t[1] + 1
             local b = a * 2
             sum = sum + b - a - i
         end
         return sum + t[1] + t[2]",
        5150,
    );
    // reverse an array in place, the classic use
    string(
        "local t = {'a', 'b', 'c', 'd', 'e'}
         local i, j = 1, #t
         while i < j do
             t[i], t[j] = t[j], t[i]
             i, j = i + 1, j - 1
         end
         return table.concat(t)",
        "edcba",
    );
}

#[test]
fn single_target_and_expression_lists_still_work() {
    int("local t = {} t.x = 5 return t.x", 5);
    int("local t = {x = 1, y = 2} local function f() return t.x, t.y end local a, b = f() return a * 10 + b", 12);
    int("local t = {x = 1, y = 2} local a, b = t.x, t.y return a * 10 + b", 12);
    int("local t = {x = 1, y = 2} local function add(a, b) return a + b end return add(t.x, t.y)", 3);
    int("local t = {x = 1, y = 2} local u = {t.x, t.y} return u[1] * 10 + u[2]", 12);
    int("local t = {x = 1, y = 2} local u = {t.x, y = 5} return u[1] * 10 + u.y", 15);
    assert_eq!(run("local t = {x = 1, y = 2} return t.x == 1, t.y"), Ok(ExVal::Bool(true)));
}

#[test]
fn assigning_to_a_call_is_an_error() {
    assert!(run("local t = {} local function f() end t.x, f() = 1, 2").is_err());
}

#[test]
fn a_table_constructor_with_a_keyed_field_is_not_an_assignment() {
    // `{t.x, y = 5}` contains `t.x, y =` but is a constructor, in every position
    int("local t = {x = 1} local f = () -> {t.x, y = 5} return f().y + f()[1]", 6);
    int("local t = {x = 1} local function id(a) return a end local u = id({t.x, y = 5}) return u.y + u[1]", 6);
    int("local t = {x = 1} local u = {{t.x, y = 5}} return u[1].y + u[1][1]", 6);
    int("local t = {x = 1} local u u = {t.x, y = 5} return u.y + u[1]", 6);
}

#[test]
fn multiple_assignment_inside_a_function_in_a_constructor() {
    int("local t = {f = function() local a, b a, b = 1, 2 return a * 10 + b end} return t.f()", 12);
    int("local t = {f = function(o) o.a, o.b = 1, 2 return o.a * 10 + o.b end} return t.f({})", 12);
    int("local t = {function(o) o.a, o.b = 1, 2 return o.a * 10 + o.b end} return t[1]({})", 12);
    int("local function call(f) return f({}) end return call(function(o) o.a, o.b = 1, 2 return o.a * 10 + o.b end)", 12);
    int("local f = o -> do o.a, o.b = 1, 2 o.a * 10 + o.b end return f({})", 12);
}

#[test]
fn inside_nested_functions_the_slots_belong_to_the_right_frame() {
    int(
        "local outer = 1
        local function mk()
            local a, b = 10, 20
            return function(t)
                local c = 5
                t.x, t[c], a = a + c, b, 99
                return t.x + t[5] + a
            end
        end
        return mk()({}) + outer",
        15 + 20 + 99 + 1,
    );
}

#[cfg(feature = "typing")]
#[test]
fn strict_mode_checks_each_receiver_as_a_single_assignment_does() {
    // the hidden slots carry their values' types, so `n` is still a number
    let e = run("--!strict\nlocal n: number = 1\nlocal t = {}\nt.x, n.y = 1, 2").unwrap_err();
    assert!(e.contains("Cannot index number"), "{e}");
    int("--!strict\nlocal p: {x: number, y: number} = {x = 0, y = 0}\np.x, p.y = 1, 2\nreturn p.x + p.y", 3);
}
