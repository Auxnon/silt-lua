//! An embedder replaces standard natives (`print`, `clock`) by registering its own
//! under the same name after the standard library is loaded — the way a wasm host
//! supplies a console and a timer.

use std::cell::RefCell;

use silt_lua::gc_arena::Mutation;
use silt_lua::userdata::InnerResult;
use silt_lua::{Compiler, ExVal, Lua, Value, VM};

thread_local! {
    static PRINTED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn host_print<'l>(_: &mut VM<'l>, _: &Mutation<'l>, args: Vec<Value<'l>>) -> InnerResult<'l> {
    // `coerce_string` is the script-facing text; `Value`'s `Display` quotes strings.
    let line = args.iter().map(|v| v.coerce_string()).collect::<Vec<_>>().join("\t");
    PRINTED.with(|p| p.borrow_mut().push(line));
    Ok(Value::Nil)
}

fn host_clock<'l>(_: &mut VM<'l>, _: &Mutation<'l>, _: ()) -> InnerResult<'l> {
    Ok(Value::Number(1234.5))
}

#[test]
fn standard_clock_is_a_positive_number() {
    let mut lua = Lua::new_with_standard();
    let mut comp = Compiler::new();
    match lua.run(None, "return clock()", &mut comp) {
        Ok(ExVal::Number(n)) => assert!(n > 1.0e9, "{n}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn registering_a_native_of_the_same_name_overrides_print_and_clock() {
    let mut lua = Lua::new_with_standard();
    let mut comp = Compiler::new();
    lua.enter(|vm, mc| {
        vm.register_native_function(mc, "print", host_print);
        vm.register_native_function(mc, "clock", host_clock);
    });
    let out = lua
        .run(
            None,
            "print('hello', 42)
             local function log(...) print(...) end
             log('from a function')
             return clock()",
            &mut comp,
        )
        .map_err(|e| e.to_string());
    assert_eq!(out, Ok(ExVal::Number(1234.5)));
    PRINTED.with(|p| {
        assert_eq!(*p.borrow(), vec!["hello\t42".to_string(), "from a function".to_string()]);
    });
}

#[test]
fn the_override_survives_later_chunks_on_the_same_vm() {
    let mut lua = Lua::new_with_standard();
    let mut comp = Compiler::new();
    lua.enter(|vm, mc| vm.register_native_function(mc, "clock", host_clock));
    assert_eq!(
        lua.run(None, "function now() return clock() end return 1", &mut comp).map_err(|e| e.to_string()),
        Ok(ExVal::Integer(1))
    );
    assert_eq!(
        lua.run(None, "return now() + clock()", &mut comp).map_err(|e| e.to_string()),
        Ok(ExVal::Number(2469.0))
    );
}
