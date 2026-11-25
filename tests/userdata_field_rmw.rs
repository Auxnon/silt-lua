//! Read-modify-write on userdata fields registered with `add_field_method_get/set`:
//! compound assignment, `u.x = u.x * 2`, vector-valued fields, and a handle whose
//! accessors reach external shared state (a `thread_local!`).

use std::cell::RefCell;

use silt_lua::gc_arena::Mutation;
use silt_lua::userdata::{UserData, UserDataFields, UserDataMethods};
use silt_lua::{Compiler, ExVal, Lua, LuaError, Value, VM};

struct Counter {
    x: i64,
    f: f64,
    name: String,
    #[cfg(feature = "vector")]
    pos: silt_lua::glam::Vec3,
}

impl UserData for Counter {
    fn type_name() -> &'static str {
        "Counter"
    }
    fn get_id(&self) -> usize {
        31
    }
    fn add_methods<'v, M: UserDataMethods<'v, Self>>(_m: &mut M) {}
    fn add_fields<'v, F: UserDataFields<'v, Self>>(f: &mut F) {
        f.add_field_method_get("x", |_vm, _mc, c| Ok(Value::Integer(c.x)));
        f.add_field_method_set("x", |_vm, _mc, c: &mut Self, x: i64| {
            c.x = x;
            Ok(Value::Nil)
        });
        f.add_field_method_get("f", |_vm, _mc, c| Ok(Value::Number(c.f)));
        f.add_field_method_set("f", |_vm, _mc, c: &mut Self, v: f64| {
            c.f = v;
            Ok(Value::Nil)
        });
        f.add_field_method_get("name", |_vm, mc, c| {
            Ok(Value::String(silt_lua::lstr::LuaStr::gc(mc, c.name.as_str())))
        });
        f.add_field_method_set("name", |_vm, _mc, c: &mut Self, v: String| {
            c.name = v;
            Ok(Value::Nil)
        });
        #[cfg(feature = "vector")]
        {
            f.add_field_method_get("pos", |_vm, _mc, c| Ok(c.pos));
            f.add_field_method_set("pos", |_vm, _mc, c: &mut Self, v: silt_lua::glam::Vec3| {
                c.pos = v;
                Ok(Value::Nil)
            });
        }
    }
}

fn make_counter<'l>(vm: &mut VM<'l>, mc: &Mutation<'l>, _: Vec<Value<'l>>) -> Result<Value<'l>, LuaError> {
    Ok(vm.create_userdata(
        mc,
        Counter {
            x: 10,
            f: 1.5,
            name: "c".into(),
            #[cfg(feature = "vector")]
            pos: silt_lua::glam::Vec3::new(1.0, 2.0, 3.0),
        },
    ))
}

// ---- a handle into external shared state ---------------------------------------

thread_local! {
    /// The "scene": the host owns the data, scripts hold handles (indices) into it.
    static SCENE: RefCell<Vec<f64>> = const { RefCell::new(Vec::new()) };
}

struct Handle(usize);

impl UserData for Handle {
    fn type_name() -> &'static str {
        "Handle"
    }
    fn get_id(&self) -> usize {
        32
    }
    fn add_methods<'v, M: UserDataMethods<'v, Self>>(_m: &mut M) {}
    fn add_fields<'v, F: UserDataFields<'v, Self>>(f: &mut F) {
        f.add_field_method_get("value", |_vm, _mc, h| {
            Ok(Value::Number(SCENE.with(|s| s.borrow()[h.0])))
        });
        f.add_field_method_set("value", |_vm, _mc, h: &mut Self, v: f64| {
            SCENE.with(|s| s.borrow_mut()[h.0] = v);
            Ok(Value::Nil)
        });
        f.add_field_method_get("index", |_vm, _mc, h| Ok(Value::Integer(h.0 as i64)));
    }
}

fn handle<'l>(vm: &mut VM<'l>, mc: &Mutation<'l>, i: i64) -> Result<Value<'l>, LuaError> {
    Ok(vm.create_userdata(mc, Handle(i as usize)))
}

fn run(src: &str) -> Result<ExVal, String> {
    let mut lua = Lua::new_with_standard();
    let mut comp = Compiler::new();
    lua.enter(|vm, mc| {
        vm.register_native_function(mc, "counter", make_counter);
        vm.register_native_function(mc, "handle", handle);
    });
    lua.run(None, src, &mut comp).map_err(|e| e.to_string())
}
fn int(src: &str, want: i64) {
    assert_eq!(run(src), Ok(ExVal::Integer(want)), "{src}");
}
fn float(src: &str, want: f64) {
    assert_eq!(run(src), Ok(ExVal::Number(want)), "{src}");
}

#[test]
fn compound_assignment_on_an_integer_field() {
    int("local u = counter() u.x += 1 return u.x", 11);
    int("local u = counter() u.x -= 3 return u.x", 7);
    int("local u = counter() u.x *= 4 return u.x", 40);
    int("local u = counter() u.x += 1 u.x += 1 u.x += 1 return u.x", 13);
}

#[test]
fn compound_assignment_on_a_float_and_string_field() {
    float("local u = counter() u.f += 1 return u.f", 2.5);
    float("local u = counter() u.f /= 2 return u.f", 0.75);
    assert_eq!(
        run("local u = counter() u.name ..= '!' return u.name"),
        Ok(ExVal::String("c!".to_string()))
    );
}

#[test]
fn read_modify_write_spelled_out() {
    int("local u = counter() u.x = u.x * 2 return u.x", 20);
    int("local u = counter() u.x = u.x + u.x + 1 return u.x", 21);
    int("local u = counter() local v = counter() u.x = v.x + 5 v.x = u.x * 2 return u.x + v.x", 45);
}

#[test]
fn compound_assignment_through_a_table_holding_the_userdata() {
    int("local t = {u = counter()} t.u.x += 5 return t.u.x", 15);
    int("local t = {{u = counter()}} t[1].u.x *= 2 return t[1].u.x", 20);
}

#[test]
fn compound_assignment_in_a_loop_keeps_the_stack_balanced() {
    int(
        "local u = counter()
         local before = 7
         for i = 1, 100 do
             local k = i
             u.x += k
         end
         local after = 9
         return u.x + before + after",
        5076,
    );
    int(
        "local function bump(u, n) u.x += n return u.x end
         local u = counter()
         local a = bump(u, 1)
         local b = bump(u, 2)
         return a * 100 + b",
        1113,
    );
}

#[test]
fn multiple_assignment_to_userdata_fields() {
    int("local u, v = counter(), counter() u.x, v.x = 1, 2 return u.x * 10 + v.x", 12);
    int("local u, v = counter(), counter() u.x = 1 v.x = 2 u.x, v.x = v.x, u.x return u.x * 10 + v.x", 21);
}

#[test]
fn assigning_an_unregistered_field_is_an_error() {
    assert!(run("local u = counter() u.nope = 1").is_err());
    assert!(run("local u = counter() u.nope += 1").is_err());
}

#[cfg(feature = "vector")]
#[test]
fn vec3_field_read_modify_write() {
    float("local u = counter() u.pos = u.pos + vec3(1, 0, 0) return u.pos.x", 2.0);
    float("local u = counter() u.pos += vec3(1, 0, 0) return u.pos.x", 2.0);
    float("local u = counter() u.pos += vec3(1, 0, 0) u.pos += vec3(1, 10, 0) return u.pos.x + u.pos.y", 15.0);
    float("local u = counter() u.pos *= 2 return u.pos.z", 6.0);
    float("local u = counter() u.pos = u.pos:with_y(9) return u.pos.y", 9.0);
    int("local u = counter() u.pos = quat_axis(vec3(0, 0, 1), math.pi) * u.pos return math.floor(u.pos.x + 0.5)", -1);
    // a component cannot be assigned through the field: vectors are values
    assert!(run("local u = counter() u.pos.x = 5").unwrap_err().contains("read-only"));
}

#[test]
fn handle_accessors_reach_thread_local_state() {
    SCENE.with(|s| *s.borrow_mut() = vec![1.0, 2.0, 3.0]);
    assert_eq!(
        run("local a, b = handle(0), handle(2)
             a.value += 10
             b.value = b.value * a.value
             a.value -= 1
             return a.value + b.value"),
        Ok(ExVal::Number(43.0))
    );
    SCENE.with(|s| assert_eq!(*s.borrow(), vec![10.0, 2.0, 33.0]));
}

#[test]
fn two_handles_to_the_same_slot_see_each_others_writes() {
    SCENE.with(|s| *s.borrow_mut() = vec![5.0]);
    assert_eq!(
        run("local a, b = handle(0), handle(0)
             a.value += 1
             b.value += 1
             return a.value"),
        Ok(ExVal::Number(7.0))
    );
}

#[test]
fn many_short_lived_handles_in_a_loop() {
    SCENE.with(|s| *s.borrow_mut() = vec![0.0; 4]);
    assert_eq!(
        run("for i = 1, 2000 do
                 local h = handle(i % 4)
                 h.value += 1
             end
             return handle(0).value + handle(1).value + handle(2).value + handle(3).value"),
        Ok(ExVal::Number(2000.0))
    );
}
