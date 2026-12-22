//! The weak list behind `drain_userdata` must not grow without bound for a host that
//! creates many short-lived userdata and never drains.

use silt_lua::gc_arena::Mutation;
use silt_lua::userdata::{UserData, UserDataFields, UserDataMethods};
use silt_lua::{Compiler, ExVal, Lua, LuaError, Value, VM};

struct Handle(i64);

impl UserData for Handle {
    fn type_name() -> &'static str {
        "Handle"
    }
    fn get_id(&self) -> usize {
        self.0 as usize
    }
    fn add_methods<'v, M: UserDataMethods<'v, Self>>(_m: &mut M) {}
    fn add_fields<'v, F: UserDataFields<'v, Self>>(f: &mut F) {
        f.add_field_method_get("id", |_vm, _mc, h| Ok(Value::Integer(h.0)));
    }
}

fn handle<'l>(vm: &mut VM<'l>, mc: &Mutation<'l>, i: i64) -> Result<Value<'l>, LuaError> {
    Ok(vm.create_userdata(mc, Handle(i)))
}

fn vm() -> Lua {
    let mut lua = Lua::new_with_standard();
    lua.enter(|vm, mc| vm.register_native_function(mc, "handle", handle));
    lua
}

fn run(lua: &mut Lua, src: &str) -> ExVal {
    lua.run(None, src, &mut Compiler::new()).map_err(|e| e.to_string()).unwrap()
}

const N: usize = 200_000;

#[test]
fn short_lived_userdata_do_not_accumulate_without_a_drain() {
    let mut lua = vm();
    let out = run(
        &mut lua,
        "local s = 0 for i = 1, 200000 do local h = handle(i) s = s + h.id end return s",
    );
    assert_eq!(out, ExVal::Integer((N * (N + 1) / 2) as i64));
    let listed = lua.enter(|vm, _| vm.drain_userdata().len());
    // The collector runs as the loop allocates, so dead handles get swept from the
    // list as it fills; without that it would hold all 200k.
    assert!(listed < N / 4, "weak list still holds {listed} of {N} handles");
}

#[test]
fn live_userdata_stay_listed_and_usable() {
    let mut lua = vm();
    run(
        &mut lua,
        "keep = {} for i = 1, 5000 do keep[i] = handle(i) local tmp = handle(-i) end return 1",
    );
    lua.collect_full();
    lua.collect_full();
    // push the list through at least one more sweep
    run(&mut lua, "for i = 1, 20000 do local tmp = handle(0) end return 1");
    let drained = lua.enter(|vm, _| vm.drain_userdata());
    let live: Vec<_> = drained.iter().filter(|w| !w.is_dropped()).collect();
    let kept = live.iter().filter(|w| (1..=5000).contains(&(w.id() as i64))).count();
    assert_eq!(kept, 5000, "every userdata still referenced by the script is listed");
    assert_eq!(run(&mut lua, "return keep[1234].id + keep[5000].id"), ExVal::Integer(6234));
}

#[test]
fn drain_returns_new_userdata_in_creation_order() {
    let mut lua = vm();
    run(&mut lua, "a, b, c = handle(1), handle(2), handle(3) return 1");
    let ids: Vec<usize> = lua.enter(|vm, _| vm.drain_userdata().iter().map(|w| w.id()).collect());
    assert_eq!(ids, vec![1, 2, 3]);
    // a second drain only has what was created since
    run(&mut lua, "d = handle(4) return 1");
    let ids: Vec<usize> = lua.enter(|vm, _| vm.drain_userdata().iter().map(|w| w.id()).collect());
    assert_eq!(ids, vec![4]);
}

#[test]
fn tracking_can_be_turned_off() {
    let mut lua = vm();
    lua.enter(|vm, _| vm.set_userdata_tracking(false));
    assert_eq!(run(&mut lua, "local h = handle(7) return h.id"), ExVal::Integer(7));
    assert_eq!(lua.enter(|vm, _| vm.drain_userdata().len()), 0);
    lua.enter(|vm, _| vm.set_userdata_tracking(true));
    run(&mut lua, "x = handle(8) return 1");
    assert_eq!(lua.enter(|vm, _| vm.drain_userdata().len()), 1);
}
