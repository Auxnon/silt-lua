use std::rc::Rc;

use gc_arena::{Gc, Mutation};

use crate::{
    lstr::LuaStr,
    error::SiltError,
    function::{NativeFunctionRaw, WrappedFn},
    prelude::VM,
    userdata::{InnerResult, TestEnt},
    value::Value,
};

/// Build a `Value::NativeFunction` from a multi-return native closure — used to
/// hand back the iterator functions from `pairs`/`ipairs`.
fn make_native_multi<'gc>(
    mc: &Mutation<'gc>,
    f: fn(&mut VM<'gc>, &Mutation<'gc>, &[Value<'gc>]) -> Result<Vec<Value<'gc>>, SiltError>,
) -> Value<'gc> {
    Value::NativeFunction(Gc::new(mc, WrappedFn::new(Rc::new(NativeFunctionRaw::new_multi(f)))))
}

/// `os.clock()`: seconds since the program started, from a monotonic clock (Lua's
/// is processor time, which std can't read; for timing code the two agree).
pub fn os_clock<'lua>(_: &mut VM<'lua>, _: &Mutation<'lua>, _: ()) -> InnerResult<'lua> {
    Ok(Value::Number(time::running()))
}

/// `os.time()`: whole seconds since the Unix epoch. The table form
/// (`os.time{year=...}`) is not supported.
pub fn os_time<'lua>(_: &mut VM<'lua>, _: &Mutation<'lua>, args: Vec<Value<'lua>>) -> InnerResult<'lua> {
    if !matches!(args.first(), None | Some(Value::Nil)) {
        return Err(SiltError::Custom("os.time with a date table is not supported".into()));
    }
    Ok(Value::Integer(time::since_epoch() as i64))
}

/// `clock()` — seconds since the Unix epoch, as a float.
///
/// On `wasm32-unknown-unknown` there is no system clock (`SystemTime::now()` panics
/// there): with the `js-clock` feature this and `os.clock`/`os.time` read JavaScript's
/// clocks, and without it they return 0. An embedder on a wasm host with no JavaScript
/// should register its own (after `load_standard_library`).
pub fn clock<'lua>(_: &mut VM<'lua>, _: &Mutation<'lua>, _: ()) -> InnerResult<'lua> {
    Ok(Value::Number(time::since_epoch()))
}

/// Where the time comes from: std, except on wasm32-unknown-unknown, where std's
/// clocks panic.
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
mod time {
    use std::sync::OnceLock;
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    pub fn since_epoch() -> f64 {
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
    }

    /// Seconds since the first call.
    pub fn running() -> f64 {
        static START: OnceLock<Instant> = OnceLock::new();
        START.get_or_init(Instant::now).elapsed().as_secs_f64()
    }
}

#[cfg(all(target_arch = "wasm32", target_os = "unknown", feature = "js-clock"))]
mod time {
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_namespace = Date, js_name = now)]
        fn date_now() -> f64;
        // on the page, in a worker and in Node alike
        #[wasm_bindgen(js_namespace = performance, js_name = now)]
        fn performance_now() -> f64;
    }

    pub fn since_epoch() -> f64 {
        date_now() / 1000.0
    }

    /// Seconds since the page (or the worker) started.
    pub fn running() -> f64 {
        performance_now() / 1000.0
    }
}

#[cfg(all(target_arch = "wasm32", target_os = "unknown", not(feature = "js-clock")))]
mod time {
    pub fn since_epoch() -> f64 {
        0.0
    }

    pub fn running() -> f64 {
        0.0
    }
}

pub fn print<'lua>(vm: &mut VM<'lua>, mc: &Mutation<'lua>, args: Vec<Value<'lua>>) -> InnerResult<'lua> {
    // As in Lua: each value as `tostring` gives it (so `__tostring` applies and
    // strings are unquoted), separated by tabs.
    let mut parts = Vec::with_capacity(args.len());
    for v in &args {
        parts.push(tostring(vm, mc, vec![v.clone()])?.coerce_string());
    }
    let s = parts.join("\t");
    println!("{}", s);

    // Route to the JS console when built as a standalone wasm module.
    #[cfg(feature = "wasm")]
    unsafe {
        crate::jprintln(s.as_str());
    }

    Ok(Value::Nil)
}

pub fn table_insert<'lua>(
    _: &mut VM,
    mc: &Mutation<'lua>,
    args: (Value<'lua>, Value<'lua>, Option<Value<'lua>>),
) -> InnerResult<'lua> {
    match &args.0 {
        Value::Table(t) => {
            let mut table = t.borrow_mut(mc);
            match args.2 {
                Some(v) => {
                    let key = args.1;
                    return table.insert(key,v);
                }
                None => {
                    table.push(args.1);
                }
            }
        }
        _ => return Err(crate::LuaError::VmNonTableOperations(args.0.to_error())),
    }
    Ok(Value::Nil)
}

/// `table.sort(t [, comp])`: sort `t[1..#t]` in place, by `<` or by `comp(a, b)`
/// (true when `a` must come before `b`). A stable merge sort, so an error from a
/// comparison (or from comparing mismatched types) stops the sort and propagates,
/// and an inconsistent comparator yields some order rather than a panic. The
/// values are read out first, so a comparator may look at `t` while it runs.
pub fn table_sort<'lua>(
    vm: &mut VM<'lua>,
    mc: &Mutation<'lua>,
    args: &[Value<'lua>],
) -> Result<Vec<Value<'lua>>, SiltError> {
    let t = match args.first() {
        Some(Value::Table(t)) => *t,
        other => {
            return Err(SiltError::Custom(format!(
                "bad argument #1 to 'sort' (table expected, got {})",
                other.map_or("no value", |v| v.type_name())
            )))
        }
    };
    let comp = match args.get(1) {
        None | Some(Value::Nil) => None,
        Some(f @ (Value::Closure(_) | Value::Function(_) | Value::NativeFunction(_))) => Some(f.clone()),
        Some(v) => {
            return Err(SiltError::Custom(format!(
                "bad argument #2 to 'sort' (function expected, got {})",
                v.to_error()
            )))
        }
    };
    let mut items: Vec<Value<'lua>> = {
        let b = t.borrow();
        (1..=b.border()).map(|i| b.get_value(&Value::Integer(i))).collect()
    };
    let mut less = |a: &Value<'lua>, b: &Value<'lua>| -> Result<bool, SiltError> {
        match &comp {
            None => VM::is_less(a, b),
            Some(f) => Ok(VM::is_truthy(&vm.call_protected(mc, f.clone(), &[a.clone(), b.clone()])?)),
        }
    };
    merge_sort(&mut items, &mut less)?;
    let mut b = t.borrow_mut(mc);
    for (i, v) in items.into_iter().enumerate() {
        b.set(Value::Integer(i as i64 + 1), v);
    }
    Ok(vec![])
}

/// Stable top-down merge sort with a fallible `less`.
fn merge_sort<T: Clone, E>(
    v: &mut [T],
    less: &mut impl FnMut(&T, &T) -> Result<bool, E>,
) -> Result<(), E> {
    let n = v.len();
    if n < 2 {
        return Ok(());
    }
    if n <= 12 {
        // insertion sort for short runs
        for i in 1..n {
            let mut j = i;
            while j > 0 && less(&v[j], &v[j - 1])? {
                v.swap(j, j - 1);
                j -= 1;
            }
        }
        return Ok(());
    }
    let mid = n / 2;
    merge_sort(&mut v[..mid], less)?;
    merge_sort(&mut v[mid..], less)?;
    let left = v[..mid].to_vec();
    let right = v[mid..].to_vec();
    let (mut i, mut j, mut k) = (0, 0, 0);
    while i < left.len() && j < right.len() {
        // take from the right only when strictly less: stable
        if less(&right[j], &left[i])? {
            v[k] = right[j].clone();
            j += 1;
        } else {
            v[k] = left[i].clone();
            i += 1;
        }
        k += 1;
    }
    for x in left[i..].iter().chain(&right[j..]) {
        v[k] = x.clone();
        k += 1;
    }
    Ok(())
}

pub fn table_remove<'lua>(
    _: &mut VM,
    mc: &Mutation<'lua>,
    args: (Value<'lua>, Option<Value<'lua>>),
) -> InnerResult<'lua> {
    match &args.0 {
        Value::Table(t) => {
            let mut table = t.borrow_mut(mc);
            // `table.remove(t)` removes the last element (#t); `table.remove(t, pos)`
            // removes the element at `pos` and shifts the rest down. Returns the value
            // removed (nil for an empty table).
            let pos = match args.1 {
                Some(key) => key.strict_int()?,
                None => table.border(),
            };
            Ok(table.remove_at(pos))
        }
        _ => Err(crate::LuaError::VmNonTableOperations(args.0.to_error())),
    }
}

pub fn setmetatable<'lua>(
    _: &mut VM,
    mc: &Mutation<'lua>,
    args: Vec<Value<'lua>>,
) -> InnerResult<'lua> {
    // println!("we caled setmetatable");
    // let t=args.
    // let metatable = args[1].clone();
    match &args[0] {
        Value::Table(t) => t.borrow_mut(mc).set_metatable(args[1].clone()),
        Value::String(_s) => {}
        _ => {
            println!("cant set metatable on this non table"); // TODO
        }
    }
    // Lua's `setmetatable` returns its first argument so `local t = setmetatable({}, mt)`
    // works as the idiomatic constructor pattern.
    Ok(args[0].clone())
}

pub fn getmetatable<'lua>(
    _: &mut VM,
    _: &Mutation<'lua>,
    args: Vec<Value<'lua>>,
) -> InnerResult<'lua> {
    Ok(if let Value::Table(t) = args[0] {
        t.borrow().get_metatable()
    } else {
        Value::Nil
    })
}

/// `pcall(f, ...)` — call `f` with the given args in protected mode. Returns
/// `true, results...` on success, or `false, errmessage` if `f` (or anything it
/// calls) raises an error. Never propagates the error itself.
pub fn lua_pcall<'lua>(
    vm: &mut VM<'lua>,
    mc: &Mutation<'lua>,
    args: &[Value<'lua>],
) -> Result<Vec<Value<'lua>>, SiltError> {
    let func = match args.first() {
        Some(f) => f.clone(),
        None => {
            return Err(SiltError::Custom(
                "bad argument #1 to 'pcall' (value expected)".into(),
            ))
        }
    };
    match vm.call_protected(mc, func, &args[1..]) {
        Ok(v) => Ok(vec![Value::Bool(true), v]),
        Err(e) => Ok(vec![Value::Bool(false), Value::String(LuaStr::gc(mc, format!("{}", e)))]),
    }
}

/// `table.concat(list [, sep [, i [, j]]])` — join the sequence `list[i..j]` into a
/// string separated by `sep` (default ""). Only string/number elements are allowed.
pub fn table_concat<'lua>(
    _: &mut VM<'lua>,
    mc: &Mutation<'lua>,
    args: &[Value<'lua>],
) -> Result<Vec<Value<'lua>>, SiltError> {
    let t = match args.first() {
        Some(Value::Table(t)) => *t,
        _ => {
            return Err(SiltError::Custom(
                "bad argument #1 to 'concat' (table expected)".into(),
            ))
        }
    };
    let sep = match args.get(1) {
        Some(Value::Nil) | None => String::new(),
        Some(v @ (Value::String(_) | Value::Integer(_) | Value::Number(_))) => v.coerce_string(),
        Some(_) => {
            return Err(SiltError::Custom(
                "bad argument #2 to 'concat' (string expected)".into(),
            ))
        }
    };
    let tb = t.borrow();
    let i = match args.get(2) {
        Some(Value::Integer(i)) => *i,
        _ => 1,
    };
    let j = match args.get(3) {
        Some(Value::Integer(j)) => *j,
        _ => tb.len() as i64,
    };
    let mut out = String::new();
    let mut k = i;
    while k <= j {
        match tb.getn(k as usize) {
            Some(v @ (Value::String(_) | Value::Integer(_) | Value::Number(_))) => {
                out.push_str(&v.coerce_string())
            }
            _ => {
                return Err(SiltError::Custom(format!(
                    "invalid value (at index {}) in table for 'concat'",
                    k
                )))
            }
        }
        if k < j {
            out.push_str(&sep);
        }
        k += 1;
    }
    Ok(vec![Value::String(LuaStr::gc(mc, out))])
}

/// `table.unpack(list [, i [, j]])` — return the sequence elements `list[i..j]` as
/// multiple values (defaults: i = 1, j = #list).
/// `select(n, ...)`: the arguments from the n-th on (negative n counts from the
/// end); `select('#', ...)`: how many arguments there are.
pub fn lua_select<'lua>(
    _: &mut VM<'lua>,
    _: &Mutation<'lua>,
    args: &[Value<'lua>],
) -> Result<Vec<Value<'lua>>, SiltError> {
    let rest = &args[args.len().min(1)..];
    let n = match args.first() {
        Some(Value::String(s)) if s.as_str() == "#" => return Ok(vec![Value::Integer(rest.len() as i64)]),
        Some(Value::Integer(i)) => *i,
        Some(Value::Number(f)) if f.fract() == 0.0 => *f as i64,
        _ => {
            return Err(SiltError::Custom(
                "bad argument #1 to 'select' (number expected)".into(),
            ))
        }
    };
    let len = rest.len() as i64;
    let start = if n > 0 {
        n - 1
    } else if n < 0 && -n <= len {
        len + n
    } else {
        return Err(SiltError::Custom(
            "bad argument #1 to 'select' (index out of range)".into(),
        ));
    };
    Ok(rest[(start.min(len)) as usize..].to_vec())
}

pub fn table_unpack<'lua>(
    _: &mut VM<'lua>,
    _: &Mutation<'lua>,
    args: &[Value<'lua>],
) -> Result<Vec<Value<'lua>>, SiltError> {
    let t = match args.first() {
        Some(Value::Table(t)) => *t,
        _ => {
            return Err(SiltError::Custom(
                "bad argument #1 to 'unpack' (table expected)".into(),
            ))
        }
    };
    let tb = t.borrow();
    let i = match args.get(1) {
        Some(Value::Integer(i)) => *i,
        _ => 1,
    };
    let j = match args.get(2) {
        Some(Value::Integer(j)) => *j,
        _ => tb.len() as i64,
    };
    let mut out = vec![];
    let mut k = i;
    while k <= j {
        out.push(tb.getn(k as usize).cloned().unwrap_or(Value::Nil));
        k += 1;
    }
    Ok(out)
}

pub fn select<'lua>(_: &mut VM, _: &Mutation<'lua>, _args: Vec<Value<'lua>>) -> InnerResult<'lua> {
    // Value::Nil
    todo!()
}

pub fn test_ent<'lua>(
    vm: &mut VM<'lua>,
    mc: &Mutation<'lua>,
    _args: Vec<Value<'lua>>,
) -> InnerResult<'lua> {
    let e = TestEnt::new(4., 5., 6.);
    Ok(vm.create_userdata(mc, e))
}

// ============================================================================
// Base library (single-return subset)
// ============================================================================

/// In Lua only `false` and `nil` are falsy.
fn truthy(v: &Value) -> bool {
    !matches!(v, Value::Nil | Value::Bool(false))
}

/// Coerce a value to f64 for math, accepting numeric strings (Lua semantics).
fn to_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Integer(i) => Some(*i as f64),
        Value::Number(n) => Some(*n),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

pub fn lua_type<'lua>(_: &mut VM, mc: &Mutation<'lua>, args: Vec<Value<'lua>>) -> InnerResult<'lua> {
    let v = args.first().cloned().unwrap_or(Value::Nil);
    Ok(Value::String(LuaStr::gc(mc, v.type_name())))
}

pub fn tostring<'lua>(vm: &mut VM<'lua>, mc: &Mutation<'lua>, args: Vec<Value<'lua>>) -> InnerResult<'lua> {
    let v = args.first().cloned().unwrap_or(Value::Nil);
    // A userdata with a `__tostring` metamethod controls its own representation.
    if let Value::UserData(ud) = &v {
        match crate::userdata::vm_integration::call_meta_method(
            vm,
            mc,
            *ud,
            crate::userdata::MetaMethod::ToString,
            &[v.clone()],
        ) {
            Ok(res) => return Ok(res),
            Err(SiltError::MetaMethodMissing(_)) => {} // no __tostring → fall through
            Err(e) => return Err(e),
        }
    }
    // Reference types get a Lua-style `type: 0xADDR` so distinct tables/functions are
    // distinguishable (bare `coerce_string` collapses every table to "table" and every
    // builtin to "native_function", so `tostring(a) == tostring(b)` for all of them).
    // `coerce_string` is left untouched — it is shared with `..` concatenation.
    let s = match &v {
        Value::Table(t) => format!("table: {:p}", Gc::as_ptr(*t)),
        Value::Function(f) => format!("function: {:p}", Gc::as_ptr(*f)),
        Value::Closure(c) => format!("function: {:p}", Gc::as_ptr(*c)),
        Value::NativeFunction(f) => format!("function: builtin: {:p}", Gc::as_ptr(*f)),
        _ => v.coerce_string(),
    };
    Ok(Value::String(LuaStr::gc(mc, s)))
}

pub fn tonumber<'lua>(
    _: &mut VM,
    _: &Mutation<'lua>,
    args: (Value<'lua>, Option<Value<'lua>>),
) -> InnerResult<'lua> {
    // tonumber(s, base): parse string `s` in the given integer base
    if let Some(base) = args.1 {
        let radix = base.coerce_int();
        if let Value::String(s) = &args.0 {
            if (2..=36).contains(&radix) {
                return Ok(i64::from_str_radix(s.trim(), radix as u32)
                    .map(Value::Integer)
                    .unwrap_or(Value::Nil));
            }
        }
        return Ok(Value::Nil);
    }
    Ok(match args.0 {
        v @ (Value::Integer(_) | Value::Number(_)) => v,
        Value::String(s) => {
            let t = s.trim();
            if let Ok(i) = t.parse::<i64>() {
                Value::Integer(i)
            } else if let Ok(f) = t.parse::<f64>() {
                Value::Number(f)
            } else if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
                i64::from_str_radix(hex, 16)
                    .map(Value::Integer)
                    .unwrap_or(Value::Nil)
            } else {
                Value::Nil
            }
        }
        _ => Value::Nil,
    })
}

pub fn assert<'lua>(_: &mut VM, _: &Mutation<'lua>, args: Vec<Value<'lua>>) -> InnerResult<'lua> {
    let v = args.first().cloned().unwrap_or(Value::Nil);
    if truthy(&v) {
        // Lua returns all its arguments; with single-return we return the first.
        Ok(v)
    } else {
        let msg = args
            .get(1)
            .map(|m| m.coerce_string())
            .unwrap_or_else(|| "assertion failed!".to_string());
        Err(crate::LuaError::Custom(msg))
    }
}

pub fn error<'lua>(_: &mut VM, _: &Mutation<'lua>, args: Vec<Value<'lua>>) -> InnerResult<'lua> {
    let msg = args
        .first()
        .map(|m| m.coerce_string())
        .unwrap_or_else(|| "nil".to_string());
    Err(crate::LuaError::Custom(msg))
}

// ============================================================================
// Iteration: next / pairs / ipairs (multi-return)
// ============================================================================

/// `rawget(t, k)` — `t[k]` without consulting `__index`.
pub fn rawget<'lua>(
    _: &mut VM<'lua>,
    _: &Mutation<'lua>,
    (t, k): (Value<'lua>, Value<'lua>),
) -> InnerResult<'lua> {
    match t {
        Value::Table(t) => Ok(t.borrow().get_value(&k)),
        _ => Err(SiltError::Custom("bad argument #1 to 'rawget' (table expected)".into())),
    }
}

/// `rawset(t, k, v)` — `t[k] = v` without consulting `__newindex`; returns `t`.
pub fn rawset<'lua>(
    _: &mut VM<'lua>,
    mc: &Mutation<'lua>,
    (t, k, v): (Value<'lua>, Value<'lua>, Value<'lua>),
) -> InnerResult<'lua> {
    match t {
        Value::Table(tb) => {
            tb.borrow_mut(mc).set(k, v);
            Ok(t)
        }
        _ => Err(SiltError::Custom("bad argument #1 to 'rawset' (table expected)".into())),
    }
}

/// `next(t [,k])` — stateless step over a table; returns the next key/value, or
/// a single `nil` when exhausted.
pub fn lua_next<'lua>(
    _: &mut VM<'lua>,
    _: &Mutation<'lua>,
    args: &[Value<'lua>],
) -> Result<Vec<Value<'lua>>, SiltError> {
    let t = match args.first() {
        Some(Value::Table(t)) => *t,
        _ => return Err(SiltError::Custom("bad argument #1 to 'next' (table expected)".into())),
    };
    let key = args.get(1).cloned().unwrap_or(Value::Nil);
    match t.borrow().next_entry(&key) {
        Some((k, v)) => Ok(vec![k, v]),
        None => Ok(vec![Value::Nil]),
    }
}

/// `pairs(t)` → `(next, t, nil)` — the generic-for iteration triple.
pub fn lua_pairs<'lua>(
    vm: &mut VM<'lua>,
    mc: &Mutation<'lua>,
    args: &[Value<'lua>],
) -> Result<Vec<Value<'lua>>, SiltError> {
    match args.first() {
        Some(t @ Value::Table(_)) => Ok(vec![make_native_multi(mc, lua_next), t.clone(), Value::Nil]),
        Some(Value::UserData(ud)) => {
            // A userdata is iterable iff it defines `__pairs`. Lua 5.2/5.3 semantics:
            // `pairs(ud)` calls `__pairs(ud)`. Our metamethods are single-return, so
            // `__pairs` yields the iterator FUNCTION and `pairs` supplies the state/
            // control itself: `(iter, ud, nil)`. `call_meta_method` errors if absent.
            let ud_gc = *ud;
            let ud_val = Value::UserData(ud_gc);
            let iter = crate::userdata::vm_integration::call_meta_method(
                vm,
                mc,
                ud_gc,
                crate::userdata::MetaMethod::Pairs,
                &[ud_val.clone()],
            )?;
            Ok(vec![iter, ud_val, Value::Nil])
        }
        _ => Err(SiltError::Custom(
            "bad argument #1 to 'pairs' (table or userdata with __pairs expected)".into(),
        )),
    }
}

/// The iterator returned by `ipairs`: `iter(t, i)` → `(i+1, t[i+1])` or `nil`.
fn ipairs_iter<'lua>(
    _: &mut VM<'lua>,
    _: &Mutation<'lua>,
    args: &[Value<'lua>],
) -> Result<Vec<Value<'lua>>, SiltError> {
    let t = match args.first() {
        Some(Value::Table(t)) => *t,
        _ => return Err(SiltError::Custom("bad argument to ipairs iterator".into())),
    };
    let i = args.get(1).map(|v| v.coerce_int()).unwrap_or(0) + 1;
    let v = t.borrow().get_value(&Value::Integer(i));
    if matches!(v, Value::Nil) {
        Ok(vec![Value::Nil])
    } else {
        Ok(vec![Value::Integer(i), v])
    }
}

/// `ipairs(t)` → `(iter, t, 0)` — sequential integer-key iteration from 1.
pub fn lua_ipairs<'lua>(
    _: &mut VM<'lua>,
    mc: &Mutation<'lua>,
    args: &[Value<'lua>],
) -> Result<Vec<Value<'lua>>, SiltError> {
    let t = match args.first() {
        Some(t @ Value::Table(_)) => t.clone(),
        _ => return Err(SiltError::Custom("bad argument #1 to 'ipairs' (table expected)".into())),
    };
    Ok(vec![make_native_multi(mc, ipairs_iter), t, Value::Integer(0)])
}

// ============================================================================
// math library
// ============================================================================

fn math_unary<'lua>(
    args: &[Value<'lua>],
    name: &str,
    f: impl Fn(f64) -> f64,
) -> InnerResult<'lua> {
    match args.first().and_then(to_f64) {
        Some(n) => Ok(Value::Number(f(n))),
        None => Err(crate::LuaError::Custom(format!(
            "bad argument #1 to '{}' (number expected)",
            name
        ))),
    }
}

/// `math.modf(x)` — split `x` into its integral and fractional parts, returned as
/// TWO values (integral as a float, fractional). A genuine typed multi-return native
/// fn: `R = (f64, f64)` spreads via `ToLuaMulti`.
pub fn math_modf<'lua>(
    _: &mut VM,
    _: &Mutation<'lua>,
    args: Vec<Value<'lua>>,
) -> Result<(f64, f64), SiltError> {
    let n = match args.first() {
        Some(v) => to_f64(v).ok_or_else(|| SiltError::Custom("bad argument #1 to 'modf'".into()))?,
        None => return Err(SiltError::Custom("bad argument #1 to 'modf'".into())),
    };
    Ok((n.trunc(), n.fract()))
}

pub fn math_floor<'lua>(_: &mut VM, _: &Mutation<'lua>, args: Vec<Value<'lua>>) -> InnerResult<'lua> {
    match args.first() {
        Some(Value::Integer(i)) => Ok(Value::Integer(*i)),
        Some(v) => match to_f64(v) {
            Some(n) => Ok(Value::Integer(n.floor() as i64)),
            None => Err(crate::LuaError::Custom("bad argument #1 to 'floor'".into())),
        },
        None => Err(crate::LuaError::Custom("bad argument #1 to 'floor'".into())),
    }
}

pub fn math_ceil<'lua>(_: &mut VM, _: &Mutation<'lua>, args: Vec<Value<'lua>>) -> InnerResult<'lua> {
    match args.first() {
        Some(Value::Integer(i)) => Ok(Value::Integer(*i)),
        Some(v) => match to_f64(v) {
            Some(n) => Ok(Value::Integer(n.ceil() as i64)),
            None => Err(crate::LuaError::Custom("bad argument #1 to 'ceil'".into())),
        },
        None => Err(crate::LuaError::Custom("bad argument #1 to 'ceil'".into())),
    }
}

pub fn math_abs<'lua>(_: &mut VM, _: &Mutation<'lua>, args: Vec<Value<'lua>>) -> InnerResult<'lua> {
    match args.first() {
        Some(Value::Integer(i)) => Ok(Value::Integer(i.abs())),
        Some(v) => match to_f64(v) {
            Some(n) => Ok(Value::Number(n.abs())),
            None => Err(crate::LuaError::Custom("bad argument #1 to 'abs'".into())),
        },
        None => Err(crate::LuaError::Custom("bad argument #1 to 'abs'".into())),
    }
}

pub fn math_sqrt<'lua>(_: &mut VM, _: &Mutation<'lua>, args: Vec<Value<'lua>>) -> InnerResult<'lua> {
    math_unary(&args, "sqrt", f64::sqrt)
}
pub fn math_sin<'lua>(_: &mut VM, _: &Mutation<'lua>, args: Vec<Value<'lua>>) -> InnerResult<'lua> {
    math_unary(&args, "sin", f64::sin)
}
pub fn math_cos<'lua>(_: &mut VM, _: &Mutation<'lua>, args: Vec<Value<'lua>>) -> InnerResult<'lua> {
    math_unary(&args, "cos", f64::cos)
}
pub fn math_tan<'lua>(_: &mut VM, _: &Mutation<'lua>, args: Vec<Value<'lua>>) -> InnerResult<'lua> {
    math_unary(&args, "tan", f64::tan)
}

pub fn math_asin<'lua>(_: &mut VM, _: &Mutation<'lua>, args: Vec<Value<'lua>>) -> InnerResult<'lua> {
    math_unary(&args, "asin", f64::asin)
}
pub fn math_acos<'lua>(_: &mut VM, _: &Mutation<'lua>, args: Vec<Value<'lua>>) -> InnerResult<'lua> {
    math_unary(&args, "acos", f64::acos)
}
pub fn math_exp<'lua>(_: &mut VM, _: &Mutation<'lua>, args: Vec<Value<'lua>>) -> InnerResult<'lua> {
    math_unary(&args, "exp", f64::exp)
}

/// The numeric argument at `idx` (0-based), or Lua's "bad argument" error.
fn math_arg(args: &[Value], idx: usize, name: &str) -> Result<f64, SiltError> {
    args.get(idx).and_then(to_f64).ok_or_else(|| {
        SiltError::Custom(format!("bad argument #{} to '{}' (number expected)", idx + 1, name))
    })
}

/// `math.atan(y [, x])` — the angle of the point `(x, y)` in radians, using the signs
/// of both to pick the quadrant (Lua 5.4; `x` defaults to 1, giving a plain arctangent).
pub fn math_atan<'lua>(_: &mut VM, _: &Mutation<'lua>, args: Vec<Value<'lua>>) -> InnerResult<'lua> {
    let y = math_arg(&args, 0, "atan")?;
    let x = match args.get(1) {
        None | Some(Value::Nil) => 1.0,
        Some(_) => math_arg(&args, 1, "atan")?,
    };
    Ok(Value::Number(y.atan2(x)))
}

/// `math.log(x [, base])` — natural logarithm, or the logarithm in `base`.
pub fn math_log<'lua>(_: &mut VM, _: &Mutation<'lua>, args: Vec<Value<'lua>>) -> InnerResult<'lua> {
    let x = math_arg(&args, 0, "log")?;
    let n = match args.get(1) {
        None | Some(Value::Nil) => x.ln(),
        Some(_) => {
            let base = math_arg(&args, 1, "log")?;
            if base == 2.0 {
                x.log2()
            } else if base == 10.0 {
                x.log10()
            } else {
                x.ln() / base.ln()
            }
        }
    };
    Ok(Value::Number(n))
}

/// `math.fmod(a, b)` — remainder of `a / b` with the quotient rounded towards zero, so
/// the result takes the sign of `a` (unlike `%`, which takes the sign of `b`). Two
/// integers give an integer; a zero integer divisor is an error.
pub fn math_fmod<'lua>(_: &mut VM, _: &Mutation<'lua>, args: Vec<Value<'lua>>) -> InnerResult<'lua> {
    if let (Some(Value::Integer(a)), Some(Value::Integer(b))) = (args.first(), args.get(1)) {
        if *b == 0 {
            return Err(SiltError::Custom("bad argument #2 to 'fmod' (zero)".into()));
        }
        return Ok(Value::Integer(a.wrapping_rem(*b)));
    }
    let a = math_arg(&args, 0, "fmod")?;
    let b = math_arg(&args, 1, "fmod")?;
    Ok(Value::Number(a % b))
}

/// Shared implementation for min/max; `want_max` selects the direction.
fn math_extreme<'lua>(args: &[Value<'lua>], want_max: bool, name: &str) -> InnerResult<'lua> {
    let mut best: Option<(f64, Value)> = None;
    for v in args {
        let f = to_f64(v).ok_or_else(|| {
            crate::LuaError::Custom(format!("bad argument to '{}' (number expected)", name))
        })?;
        let take = match &best {
            None => true,
            Some((bf, _)) => {
                if want_max {
                    f > *bf
                } else {
                    f < *bf
                }
            }
        };
        if take {
            best = Some((f, v.clone()));
        }
    }
    best.map(|(_, v)| v).ok_or_else(|| {
        crate::LuaError::Custom(format!("bad argument #1 to '{}' (value expected)", name))
    })
}

pub fn math_min<'lua>(_: &mut VM, _: &Mutation<'lua>, args: Vec<Value<'lua>>) -> InnerResult<'lua> {
    math_extreme(&args, false, "min")
}
pub fn math_max<'lua>(_: &mut VM, _: &Mutation<'lua>, args: Vec<Value<'lua>>) -> InnerResult<'lua> {
    math_extreme(&args, true, "max")
}

// Simple xorshift64 PRNG — avoids pulling in a `rand` dependency. State is
// process-wide (thread-local); `math.randomseed` resets it.
thread_local! {
    static RNG: std::cell::Cell<u64> = const { std::cell::Cell::new(0x2545_F491_4F6C_DD1D) };
}
fn next_rand() -> u64 {
    RNG.with(|r| {
        let mut x = r.get();
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        r.set(x);
        x
    })
}

pub fn math_random<'lua>(
    _: &mut VM,
    _: &Mutation<'lua>,
    args: Vec<Value<'lua>>,
) -> InnerResult<'lua> {
    let r = next_rand();
    Ok(match (args.first(), args.get(1)) {
        // no args -> float in [0, 1)
        (None, _) => Value::Number((r >> 11) as f64 / (1u64 << 53) as f64),
        // random(m) -> integer in [1, m]
        (Some(m), None) => {
            let m = m.coerce_int();
            if m < 1 {
                return Err(crate::LuaError::Custom(
                    "bad argument #1 to 'random' (interval is empty)".into(),
                ));
            }
            Value::Integer(1 + (r % m as u64) as i64)
        }
        // random(m, n) -> integer in [m, n]
        (Some(m), Some(n)) => {
            let (m, n) = (m.coerce_int(), n.coerce_int());
            if m > n {
                return Err(crate::LuaError::Custom(
                    "bad argument #2 to 'random' (interval is empty)".into(),
                ));
            }
            let span = (n - m + 1) as u64;
            Value::Integer(m + (r % span) as i64)
        }
    })
}

pub fn math_randomseed<'lua>(
    _: &mut VM,
    _: &Mutation<'lua>,
    args: Vec<Value<'lua>>,
) -> InnerResult<'lua> {
    let seed = args.first().map(|v| v.coerce_int()).unwrap_or(0) as u64;
    // xorshift must never sit at 0
    let seed = if seed == 0 { 0x2545_F491_4F6C_DD1D } else { seed };
    RNG.with(|r| r.set(seed));
    Ok(Value::Nil)
}

// ============================================================================
// string library
// ============================================================================

pub fn string_len<'lua>(_: &mut VM, _: &Mutation<'lua>, args: Vec<Value<'lua>>) -> InnerResult<'lua> {
    let s = args.first().map(|v| v.coerce_string()).unwrap_or_default();
    Ok(Value::Integer(s.len() as i64))
}

pub fn string_upper<'lua>(
    _: &mut VM,
    mc: &Mutation<'lua>,
    args: Vec<Value<'lua>>,
) -> InnerResult<'lua> {
    let s = args.first().map(|v| v.coerce_string()).unwrap_or_default();
    Ok(Value::String(LuaStr::gc(mc, s.to_uppercase())))
}

pub fn string_lower<'lua>(
    _: &mut VM,
    mc: &Mutation<'lua>,
    args: Vec<Value<'lua>>,
) -> InnerResult<'lua> {
    let s = args.first().map(|v| v.coerce_string()).unwrap_or_default();
    Ok(Value::String(LuaStr::gc(mc, s.to_lowercase())))
}

pub fn string_reverse<'lua>(
    _: &mut VM,
    mc: &Mutation<'lua>,
    args: Vec<Value<'lua>>,
) -> InnerResult<'lua> {
    let s = args.first().map(|v| v.coerce_string()).unwrap_or_default();
    Ok(Value::String(LuaStr::gc(mc, s.chars().rev().collect::<String>())))
}

pub fn string_rep<'lua>(
    _: &mut VM,
    mc: &Mutation<'lua>,
    args: (Value<'lua>, Value<'lua>),
) -> InnerResult<'lua> {
    let s = args.0.coerce_string();
    let n = args.1.coerce_int();
    Ok(Value::String(LuaStr::gc(mc, if n > 0 { s.repeat(n as usize) } else { String::new() })))
}

pub fn string_sub<'lua>(
    _: &mut VM,
    mc: &Mutation<'lua>,
    args: (Value<'lua>, Value<'lua>, Option<Value<'lua>>),
) -> InnerResult<'lua> {
    let s = args.0.coerce_string();
    let chars: Vec<char> = s.chars().collect();
    let len = chars.len() as i64;
    // resolve 1-based, possibly-negative indices (Lua semantics)
    let mut i = args.1.coerce_int();
    let mut j = args.2.map(|v| v.coerce_int()).unwrap_or(-1);
    if i < 0 {
        i = (len + i + 1).max(1);
    } else if i == 0 {
        i = 1;
    }
    if j < 0 {
        j = len + j + 1;
    } else if j > len {
        j = len;
    }
    if i > j {
        return Ok(Value::String(LuaStr::gc(mc, String::new())));
    }
    let out: String = chars[(i - 1) as usize..j as usize].iter().collect();
    Ok(Value::String(LuaStr::gc(mc, out)))
}

pub fn string_byte<'lua>(
    _: &mut VM,
    _: &Mutation<'lua>,
    args: (Value<'lua>, Option<Value<'lua>>),
) -> InnerResult<'lua> {
    // NOTE: Lua's range form `byte(s,i,j)` returns multiple values; with the
    // single-return native ABI we only support a single index for now.
    let s = args.0.coerce_string();
    let bytes = s.as_bytes();
    let len = bytes.len() as i64;
    let i = args.1.map(|v| v.coerce_int()).unwrap_or(1);
    let idx = if i < 0 { len + i + 1 } else { i };
    if idx < 1 || idx > len {
        return Ok(Value::Nil);
    }
    Ok(Value::Integer(bytes[(idx - 1) as usize] as i64))
}

pub fn string_char<'lua>(
    _: &mut VM,
    mc: &Mutation<'lua>,
    args: Vec<Value<'lua>>,
) -> InnerResult<'lua> {
    let mut s = String::new();
    for v in &args {
        let c = v.coerce_int();
        if !(0..=255).contains(&c) {
            return Err(crate::LuaError::Custom(
                "bad argument to 'char' (value out of range)".into(),
            ));
        }
        s.push(c as u8 as char);
    }
    Ok(Value::String(LuaStr::gc(mc, s)))
}

/// `string.format` — supports `%d %i %u %x %X %o %f %e %g %s %c %q %%` with the
/// `- + space # 0` flags plus width and `.precision`. Pattern-style conversions
/// are out of scope.
pub fn string_format<'lua>(
    _: &mut VM,
    mc: &Mutation<'lua>,
    args: Vec<Value<'lua>>,
) -> InnerResult<'lua> {
    let fmt = match args.first() {
        Some(v) => v.coerce_string(),
        None => return Err(crate::LuaError::Custom("bad argument #1 to 'format'".into())),
    };
    let mut out = String::new();
    let mut arg_i = 1usize;
    let mut chars = fmt.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        // flags
        let mut left = false;
        let mut zero = false;
        let mut plus = false;
        let mut space = false;
        let mut alt = false;
        while let Some(&fc) = chars.peek() {
            match fc {
                '-' => left = true,
                '0' => zero = true,
                '+' => plus = true,
                ' ' => space = true,
                '#' => alt = true,
                _ => break,
            }
            chars.next();
        }
        // width
        let mut width = 0usize;
        while let Some(&d) = chars.peek() {
            if let Some(dig) = d.to_digit(10) {
                width = width * 10 + dig as usize;
                chars.next();
            } else {
                break;
            }
        }
        // precision
        let mut precision: Option<usize> = None;
        if let Some(&'.') = chars.peek() {
            chars.next();
            let mut p = 0usize;
            while let Some(&d) = chars.peek() {
                if let Some(dig) = d.to_digit(10) {
                    p = p * 10 + dig as usize;
                    chars.next();
                } else {
                    break;
                }
            }
            precision = Some(p);
        }
        let conv = match chars.next() {
            Some(c) => c,
            None => return Err(crate::LuaError::Custom("invalid format string to 'format'".into())),
        };
        if conv == '%' {
            out.push('%');
            continue;
        }
        let arg = args.get(arg_i).cloned().unwrap_or(Value::Nil);
        arg_i += 1;
        let body = match conv {
            'd' | 'i' => {
                let n = arg.coerce_int();
                let mut s = n.unsigned_abs().to_string();
                if let Some(p) = precision {
                    if s.len() < p {
                        s = "0".repeat(p - s.len()) + &s;
                    }
                }
                let sign = if n < 0 {
                    "-"
                } else if plus {
                    "+"
                } else if space {
                    " "
                } else {
                    ""
                };
                pad_number(sign, &s, width, left, zero && precision.is_none())
            }
            'u' => {
                let n = arg.coerce_int() as u64;
                pad_number("", &n.to_string(), width, left, zero)
            }
            'x' | 'X' | 'o' => {
                let n = arg.coerce_int() as u64;
                let mut s = match conv {
                    'x' => format!("{:x}", n),
                    'X' => format!("{:X}", n),
                    _ => format!("{:o}", n),
                };
                if let Some(p) = precision {
                    if s.len() < p {
                        s = "0".repeat(p - s.len()) + &s;
                    }
                }
                let prefix = if alt && n != 0 {
                    match conv {
                        'x' => "0x",
                        'X' => "0X",
                        _ => "0",
                    }
                } else {
                    ""
                };
                pad_number(prefix, &s, width, left, zero && precision.is_none())
            }
            'f' | 'F' | 'e' | 'E' | 'g' | 'G' => {
                let n = to_f64(&arg).unwrap_or(0.0);
                let p = precision.unwrap_or(6);
                let mag = match conv {
                    'f' | 'F' => format!("{:.*}", p, n.abs()),
                    'e' => format!("{:.*e}", p, n.abs()),
                    'E' => format!("{:.*E}", p, n.abs()),
                    // %g: trim trailing zeros, pick shortest reasonable form
                    _ => {
                        let s = format!("{}", n.abs());
                        s
                    }
                };
                let sign = if n.is_sign_negative() {
                    "-"
                } else if plus {
                    "+"
                } else if space {
                    " "
                } else {
                    ""
                };
                pad_number(sign, &mag, width, left, zero)
            }
            'c' => {
                let code = arg.coerce_int();
                let s = char::from_u32(code as u32).map(|c| c.to_string()).unwrap_or_default();
                pad_str(&s, width, left)
            }
            's' => {
                let mut s = arg.coerce_string();
                if let Some(p) = precision {
                    s.truncate(p);
                }
                pad_str(&s, width, left)
            }
            'q' => {
                // quoted, escaped string literal
                let s = arg.coerce_string();
                let mut q = String::from("\"");
                for ch in s.chars() {
                    match ch {
                        '"' => q.push_str("\\\""),
                        '\\' => q.push_str("\\\\"),
                        '\n' => q.push_str("\\n"),
                        '\r' => q.push_str("\\r"),
                        '\0' => q.push_str("\\0"),
                        _ => q.push(ch),
                    }
                }
                q.push('"');
                q
            }
            other => {
                return Err(crate::LuaError::Custom(format!(
                    "invalid conversion '%{}' to 'format'",
                    other
                )))
            }
        };
        out.push_str(&body);
    }
    Ok(Value::String(LuaStr::gc(mc, out)))
}

/// Pad a string field to `width`, space-filled, honoring left alignment.
fn pad_str(s: &str, width: usize, left: bool) -> String {
    if s.len() >= width {
        return s.to_string();
    }
    let fill = " ".repeat(width - s.len());
    if left {
        format!("{}{}", s, fill)
    } else {
        format!("{}{}", fill, s)
    }
}

/// Pad a numeric field (sign/prefix + magnitude) to `width`. With `zero` and
/// right alignment the padding goes between the sign and the digits.
fn pad_number(sign: &str, mag: &str, width: usize, left: bool, zero: bool) -> String {
    let total = sign.len() + mag.len();
    if total >= width {
        return format!("{}{}", sign, mag);
    }
    let pad = width - total;
    if left {
        format!("{}{}{}", sign, mag, " ".repeat(pad))
    } else if zero {
        format!("{}{}{}", sign, "0".repeat(pad), mag)
    } else {
        format!("{}{}{}", " ".repeat(pad), sign, mag)
    }
}

// =====================================================================================
// Pattern-matching string functions: find / match / gsub
// (Lua patterns implemented in `crate::lua_pattern`.)
// =====================================================================================

use crate::lua_pattern::{self, Capture};

/// Convert a resolved capture into a Lua value (substring or 1-based position).
fn cap_to_value<'lua>(mc: &Mutation<'lua>, cap: &Capture, bytes: &[u8]) -> Value<'lua> {
    match cap {
        Capture::Str(a, b) => {
            Value::String(LuaStr::gc(mc, String::from_utf8_lossy(&bytes[*a..*b]).into_owned()))
        }
        Capture::Pos(p) => Value::Integer(*p as i64),
    }
}

/// Resolve Lua's 1-based, possibly-negative `init` argument to a 0-based byte offset.
/// Returns `None` when `init` is past the end (caller yields no match).
fn resolve_init(init: i64, len: i64) -> Option<usize> {
    let i = if init < 0 {
        (len + init + 1).max(1)
    } else if init == 0 {
        1
    } else {
        init
    };
    if i > len + 1 {
        None
    } else {
        Some((i - 1) as usize)
    }
}

/// `string.find(s, pattern [, init [, plain]])` → start, end, captures… | nil
pub fn string_find<'lua>(
    _: &mut VM<'lua>,
    mc: &Mutation<'lua>,
    args: &[Value<'lua>],
) -> Result<Vec<Value<'lua>>, SiltError> {
    let s = args
        .first()
        .ok_or_else(|| SiltError::Custom("bad argument #1 to 'find' (string expected)".into()))?
        .coerce_string();
    let pat = args
        .get(1)
        .ok_or_else(|| SiltError::Custom("bad argument #2 to 'find' (string expected)".into()))?
        .coerce_string();
    let bytes = s.as_bytes();
    let pat_bytes = pat.as_bytes();
    let len = bytes.len() as i64;
    let init = args.get(2).map(|v| v.coerce_int()).unwrap_or(1);
    let start = match resolve_init(init, len) {
        Some(s) => s,
        None => return Ok(vec![Value::Nil]),
    };
    let plain = matches!(args.get(3), Some(Value::Bool(true)));

    if plain {
        // literal substring search — magic characters are inert
        if pat_bytes.is_empty() {
            return Ok(vec![
                Value::Integer((start + 1) as i64),
                Value::Integer(start as i64),
            ]);
        }
        if let Some(pos) = bytes[start..]
            .windows(pat_bytes.len())
            .position(|w| w == pat_bytes)
        {
            let mstart = start + pos;
            return Ok(vec![
                Value::Integer((mstart + 1) as i64),
                Value::Integer((mstart + pat_bytes.len()) as i64),
            ]);
        }
        return Ok(vec![Value::Nil]);
    }

    match lua_pattern::find(bytes, pat_bytes, start)? {
        Some(m) => {
            let mut out = Vec::with_capacity(2 + m.caps.len());
            out.push(Value::Integer((m.start + 1) as i64));
            out.push(Value::Integer(m.end as i64));
            for c in &m.caps {
                out.push(cap_to_value(mc, c, bytes));
            }
            Ok(out)
        }
        None => Ok(vec![Value::Nil]),
    }
}

/// `string.match(s, pattern [, init])` → captures… (or whole match) | nil
pub fn string_match<'lua>(
    _: &mut VM<'lua>,
    mc: &Mutation<'lua>,
    args: &[Value<'lua>],
) -> Result<Vec<Value<'lua>>, SiltError> {
    let s = args
        .first()
        .ok_or_else(|| SiltError::Custom("bad argument #1 to 'match' (string expected)".into()))?
        .coerce_string();
    let pat = args
        .get(1)
        .ok_or_else(|| SiltError::Custom("bad argument #2 to 'match' (string expected)".into()))?
        .coerce_string();
    let bytes = s.as_bytes();
    let len = bytes.len() as i64;
    let init = args.get(2).map(|v| v.coerce_int()).unwrap_or(1);
    let start = match resolve_init(init, len) {
        Some(s) => s,
        None => return Ok(vec![Value::Nil]),
    };
    match lua_pattern::find(bytes, pat.as_bytes(), start)? {
        Some(m) => {
            if m.caps.is_empty() {
                Ok(vec![Value::String(LuaStr::gc(mc, 
                    String::from_utf8_lossy(&bytes[m.start..m.end]).into_owned(),
                ))])
            } else {
                Ok(m.caps.iter().map(|c| cap_to_value(mc, c, bytes)).collect())
            }
        }
        None => Ok(vec![Value::Nil]),
    }
}

/// `string.gmatch(s, pattern [, init])` → an iterator yielding each match's captures (or
/// the whole match) in turn, as Lua 5.4's: a match may not end where the previous one did,
/// so an empty match never repeats at the same place.
pub fn string_gmatch<'lua>(
    _: &mut VM<'lua>,
    mc: &Mutation<'lua>,
    args: &[Value<'lua>],
) -> Result<Vec<Value<'lua>>, SiltError> {
    let s = args
        .first()
        .ok_or_else(|| SiltError::Custom("bad argument #1 to 'gmatch' (string expected)".into()))?
        .coerce_string();
    let pat = args
        .get(1)
        .ok_or_else(|| SiltError::Custom("bad argument #2 to 'gmatch' (string expected)".into()))?
        .coerce_string();
    let src = s.as_bytes().to_vec();
    let pat = pat.as_bytes().to_vec();
    let init = args.get(2).map(|v| v.coerce_int()).unwrap_or(1);
    // past the end: an iterator that yields nothing
    let start = resolve_init(init, src.len() as i64).unwrap_or(src.len() + 1);
    // owned bytes and positions only, so the closure holds nothing the collector traces
    let pos = std::cell::Cell::new(start);
    let last = std::cell::Cell::new(None::<usize>);
    let iter = move |_: &mut VM<'lua>, mc: &Mutation<'lua>, _: &[Value<'lua>]| {
        let mut at = pos.get();
        while at <= src.len() {
            if let Some(m) = lua_pattern::match_at(&src, &pat, at)? {
                if Some(m.end) != last.get() {
                    pos.set(m.end);
                    last.set(Some(m.end));
                    return Ok(if m.caps.is_empty() {
                        vec![Value::String(LuaStr::gc(
                            mc,
                            String::from_utf8_lossy(&src[m.start..m.end]).into_owned(),
                        ))]
                    } else {
                        m.caps.iter().map(|c| cap_to_value(mc, c, &src)).collect()
                    });
                }
            }
            at += 1;
        }
        pos.set(at);
        Ok(vec![Value::Nil])
    };
    Ok(vec![Value::NativeFunction(Gc::new(
        mc,
        WrappedFn::new(Rc::new(NativeFunctionRaw::new_multi(iter))),
    ))])
}

/// The capture `idx` (0-based) as bytes, following Lua's `push_onecapture`: an out-of-range
/// index 0 means "whole match" (patterns with no explicit captures), anything else errors.
fn one_capture(idx: usize, m: &lua_pattern::MatchResult, bytes: &[u8]) -> Result<Vec<u8>, SiltError> {
    if idx >= m.caps.len() {
        if idx == 0 {
            Ok(bytes[m.start..m.end].to_vec())
        } else {
            Err(SiltError::Custom(format!("invalid capture index %{}", idx + 1)))
        }
    } else {
        match &m.caps[idx] {
            Capture::Str(a, b) => Ok(bytes[*a..*b].to_vec()),
            Capture::Pos(p) => Ok(p.to_string().into_bytes()),
        }
    }
}

/// `string.gsub(s, pattern, repl [, n])` → result, count.
/// `repl` may be a string (with `%0`–`%9` back-refs), a table (keyed by the first capture),
/// or a function (called with the captures; its first return replaces the match).
pub fn string_gsub<'lua>(
    vm: &mut VM<'lua>,
    mc: &Mutation<'lua>,
    args: &[Value<'lua>],
) -> Result<Vec<Value<'lua>>, SiltError> {
    let s = args
        .first()
        .ok_or_else(|| SiltError::Custom("bad argument #1 to 'gsub' (string expected)".into()))?
        .coerce_string();
    let pat = args
        .get(1)
        .ok_or_else(|| SiltError::Custom("bad argument #2 to 'gsub' (string expected)".into()))?
        .coerce_string();
    let repl = args.get(2).cloned().unwrap_or(Value::Nil);
    let max_n = args.get(3).and_then(|v| match v {
        Value::Nil => None,
        other => Some(other.coerce_int()),
    });

    let bytes = s.as_bytes();
    let pat_bytes = pat.as_bytes();
    let anchor = pat_bytes.first() == Some(&b'^');
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut count: i64 = 0;
    let mut s_idx = 0usize;

    loop {
        if let Some(n) = max_n {
            if count >= n {
                break;
            }
        }
        match lua_pattern::match_at(bytes, pat_bytes, s_idx)? {
            Some(m) => {
                count += 1;
                append_replacement(&mut out, &m, bytes, &repl, vm, mc)?;
                if m.end > s_idx {
                    s_idx = m.end;
                } else {
                    // empty match: emit one source byte and step past it
                    if s_idx < bytes.len() {
                        out.push(bytes[s_idx]);
                    }
                    s_idx += 1;
                }
            }
            None => {
                if s_idx < bytes.len() {
                    out.push(bytes[s_idx]);
                    s_idx += 1;
                } else {
                    break;
                }
            }
        }
        if anchor || s_idx > bytes.len() {
            break;
        }
    }
    if s_idx < bytes.len() {
        out.extend_from_slice(&bytes[s_idx..]);
    }

    Ok(vec![
        Value::String(LuaStr::gc(mc, String::from_utf8_lossy(&out).into_owned())),
        Value::Integer(count),
    ])
}

/// Append the replacement for one match `m` to `out`, per the `repl` type.
fn append_replacement<'lua>(
    out: &mut Vec<u8>,
    m: &lua_pattern::MatchResult,
    bytes: &[u8],
    repl: &Value<'lua>,
    vm: &mut VM<'lua>,
    mc: &Mutation<'lua>,
) -> Result<(), SiltError> {
    let whole = &bytes[m.start..m.end];
    match repl {
        // --- string replacement with %0..%9 back-references ---
        Value::String(_) | Value::Integer(_) | Value::Number(_) => {
            let r = repl.coerce_string();
            let rb = r.as_bytes();
            let mut i = 0;
            while i < rb.len() {
                if rb[i] == b'%' && i + 1 < rb.len() {
                    let c = rb[i + 1];
                    if c == b'%' {
                        out.push(b'%');
                    } else if c == b'0' {
                        out.extend_from_slice(whole);
                    } else if c.is_ascii_digit() {
                        out.extend_from_slice(&one_capture((c - b'1') as usize, m, bytes)?);
                    } else {
                        return Err(SiltError::Custom(
                            "invalid use of '%' in replacement string".into(),
                        ));
                    }
                    i += 2;
                } else {
                    out.push(rb[i]);
                    i += 1;
                }
            }
        }
        // --- table replacement: key = first capture (or whole match) ---
        Value::Table(t) => {
            let key = one_capture(0, m, bytes)?;
            let key = Value::String(LuaStr::gc(mc, String::from_utf8_lossy(&key).into_owned()));
            let v = t.borrow().get_value(&key);
            append_repl_result(out, v, whole)?;
        }
        // --- function replacement: call with the captures ---
        Value::Closure(_) | Value::Function(_) | Value::NativeFunction(_) => {
            let call_args: Vec<Value<'lua>> = if m.caps.is_empty() {
                vec![Value::String(LuaStr::gc(mc, String::from_utf8_lossy(whole).into_owned()))]
            } else {
                m.caps.iter().map(|c| cap_to_value(mc, c, bytes)).collect()
            };
            let v = vm.call_protected(mc, repl.clone(), &call_args)?;
            append_repl_result(out, v, whole)?;
        }
        _ => {
            return Err(SiltError::Custom(
                "bad argument #3 to 'gsub' (string/function/table expected)".into(),
            ))
        }
    }
    Ok(())
}

/// A table/function replacement result: nil or false keeps the original match; a string or
/// number is substituted; anything else is an error.
fn append_repl_result<'lua>(
    out: &mut Vec<u8>,
    v: Value<'lua>,
    whole: &[u8],
) -> Result<(), SiltError> {
    match v {
        Value::Nil | Value::Bool(false) => out.extend_from_slice(whole),
        Value::String(_) | Value::Integer(_) | Value::Number(_) => {
            out.extend_from_slice(v.coerce_string().as_bytes())
        }
        _ => {
            return Err(SiltError::Custom(
                "invalid replacement value (a string or number was expected)".into(),
            ))
        }
    }
    Ok(())
}
