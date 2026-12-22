//! Userdata hot paths: field get/set, compound assignment, a method call, and creating
//! many short-lived handles. Run with `cargo bench --bench userdata`.
//!
//! Each case runs a script loop of `N` iterations on a VM built outside the timed
//! region, so the number reported is `N` operations plus one tiny compile. The
//! `table_*` and `empty_loop` cases are the same loops without userdata, as a baseline
//! for how much of each figure is the loop itself.

use criterion::{black_box, criterion_group, criterion_main, BatchSize, Criterion};
use silt_lua::gc_arena::Mutation;
use silt_lua::userdata::{UserData, UserDataFields, UserDataMethods};
use silt_lua::{Compiler, Lua, LuaError, Value, VM};

struct Ent {
    x: f64,
}

impl UserData for Ent {
    fn type_name() -> &'static str {
        "Ent"
    }
    fn get_id(&self) -> usize {
        1
    }
    fn add_methods<'v, M: UserDataMethods<'v, Self>>(m: &mut M) {
        m.add_method_mut("add", |_vm, _mc, e: Option<&mut Ent>, n: f64| {
            let e = e.ok_or(LuaError::UDBadCall)?;
            e.x += n;
            Ok(Value::Number(e.x))
        });
    }
    fn add_fields<'v, F: UserDataFields<'v, Self>>(f: &mut F) {
        f.add_field_method_get("x", |_vm, _mc, e| Ok(Value::Number(e.x)));
        f.add_field_method_set("x", |_vm, _mc, e: &mut Self, x: f64| {
            e.x = x;
            Ok(Value::Nil)
        });
        // a few more names so lookups are not against a one-entry map
        f.add_field_method_get("y", |_vm, _mc, e| Ok(Value::Number(e.x)));
        f.add_field_method_get("z", |_vm, _mc, e| Ok(Value::Number(e.x)));
        f.add_field_method_get("name", |_vm, _mc, e| Ok(Value::Number(e.x)));
    }
}

fn make_ent<'l>(vm: &mut VM<'l>, mc: &Mutation<'l>, _: ()) -> Result<Value<'l>, LuaError> {
    Ok(vm.create_userdata(mc, Ent { x: 0.0 }))
}

fn vm() -> Lua {
    let mut lua = Lua::new_with_standard();
    lua.enter(|vm, mc| vm.register_native_function(mc, "ent", make_ent));
    lua
}

const FIELD_GET: &str = "local u = ent() local s = 0 for i = 1, 100000 do s = s + u.x end return s";
const FIELD_SET: &str = "local u = ent() for i = 1, 100000 do u.x = i end return u.x";
const COMPOUND: &str = "local u = ent() for i = 1, 100000 do u.x += 1 end return u.x";
const METHOD: &str = "local u = ent() for i = 1, 100000 do u:add(1) end return u.x";
const CREATE: &str = "for i = 1, 100000 do local h = ent() end return 1";
const CREATE_USE: &str = "local s = 0 for i = 1, 100000 do local h = ent() h.x = i s = s + h.x end return s";

const EMPTY_LOOP: &str = "local s = 0 for i = 1, 100000 do s = s + 1 end return s";
const TABLE_GET: &str = "local u = {x = 0} local s = 0 for i = 1, 100000 do s = s + u.x end return s";
const TABLE_SET: &str = "local u = {x = 0} for i = 1, 100000 do u.x = i end return u.x";
const TABLE_METHOD: &str =
    "local u = {x = 0} function u:add(n) self.x = self.x + n return self.x end for i = 1, 100000 do u:add(1) end return u.x";

fn benches(c: &mut Criterion) {
    let mut case = |name: &str, src: &'static str| {
        c.bench_function(name, |b| {
            b.iter_batched(
                || (vm(), Compiler::new()),
                |(mut lua, mut comp)| {
                    let r = lua.run(None, black_box(src), &mut comp);
                    assert!(r.is_ok());
                    // hand the VM back so tearing it down is not part of the timing
                    (lua, comp)
                },
                BatchSize::LargeInput,
            )
        });
    };
    case("ud_field_get_1e5", FIELD_GET);
    case("ud_field_set_1e5", FIELD_SET);
    case("ud_compound_assign_1e5", COMPOUND);
    case("ud_method_call_1e5", METHOD);
    case("ud_create_drop_1e5", CREATE);
    case("ud_create_use_drop_1e5", CREATE_USE);
    case("ref_run_overhead", "return 1");
    case("ref_empty_loop_1e5", EMPTY_LOOP);
    case("ref_table_field_get_1e5", TABLE_GET);
    case("ref_table_field_set_1e5", TABLE_SET);
    case("ref_table_method_call_1e5", TABLE_METHOD);
}

/// Creation with the `drain_userdata` weak list turned off.
fn untracked(c: &mut Criterion) {
    c.bench_function("ud_create_drop_untracked_1e5", |b| {
        b.iter_batched(
            || {
                let mut lua = vm();
                lua.enter(|vm, _| vm.set_userdata_tracking(false));
                (lua, Compiler::new())
            },
            |(mut lua, mut comp)| {
                let r = lua.run(None, black_box(CREATE), &mut comp);
                assert!(r.is_ok());
                (lua, comp)
            },
            BatchSize::LargeInput,
        )
    });
}

criterion_group!(userdata, benches, untracked);
criterion_main!(userdata);
