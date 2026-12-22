// Metamethods / OOP. `setmetatable`/`getmetatable`, `__index` and `__newindex` (table-
// or function-valued, incl. inheritance chains and method dispatch), the arithmetic
// metamethods, comparison (`__eq`/`__lt`/`__le`) and `__concat` are wired.
use silt_lua::{simple, valeq, ExVal};

#[test]
fn index_metamethod() {
    valeq!(
        r#"
        local base = { greet = function() return 7 end }
        local t = setmetatable({}, { __index = base })
        return t.greet()
    "#,
        ExVal::Integer(7)
    );
}

#[test]
fn add_metamethod() {
    valeq!(
        r#"
        local mt = { __add = function(a, b) return a.v + b.v end }
        local x = setmetatable({ v = 3 }, mt)
        local y = setmetatable({ v = 4 }, mt)
        return x + y
    "#,
        ExVal::Integer(7)
    );
}

#[test]
fn oop_method_dispatch() {
    valeq!(
        r#"
        local Account = {}
        Account.__index = Account
        function Account.new(balance)
            return setmetatable({ balance = balance }, Account)
        end
        function Account:deposit(n)
            self.balance = self.balance + n
        end
        local a = Account.new(100)
        a:deposit(50)
        return a.balance
    "#,
        ExVal::Integer(150)
    );
}

#[test]
fn index_inheritance_chain() {
    // Derived's metatable's __index is Base, so a lookup misses on the instance,
    // misses on Derived, and resolves on Base — multi-level inheritance.
    valeq!(
        r#"
        local Base = {}
        Base.__index = Base
        function Base:kind() return 11 end
        local Derived = setmetatable({}, { __index = Base })
        Derived.__index = Derived
        local o = setmetatable({}, Derived)
        return o:kind()
    "#,
        ExVal::Integer(11)
    );
}

#[test]
fn arithmetic_metamethods() {
    valeq!("local m={__sub=function(a,b) return a.v-b.v end} local x=setmetatable({v=9},m) local y=setmetatable({v=4},m) return x-y", ExVal::Integer(5));
    valeq!("local m={__mul=function(a,b) return a.v*b.v end} local x=setmetatable({v=3},m) local y=setmetatable({v=4},m) return x*y", ExVal::Integer(12));
}

#[test]
fn setmetatable_returns_the_table() {
    // `local t = setmetatable({}, mt)` — the idiomatic constructor relies on the
    // table being returned, not nil.
    valeq!("local t = setmetatable({x = 5}, {}) return t.x", ExVal::Integer(5));
}

#[test]
fn comparison_metamethods() {
    valeq!("local m={__lt=function(a,b) return a.v<b.v end} local x=setmetatable({v=3},m) local y=setmetatable({v=4},m) return x<y", ExVal::Bool(true));
    valeq!("local m={__le=function(a,b) return a.v<=b.v end} local x=setmetatable({v=4},m) local y=setmetatable({v=4},m) return x<=y", ExVal::Bool(true));
    valeq!("local m={__eq=function(a,b) return a.v==b.v end} local x=setmetatable({v=3},m) local y=setmetatable({v=3},m) return x==y", ExVal::Bool(true));
    valeq!("local m={__eq=function(a,b) return a.v==b.v end} local x=setmetatable({v=3},m) local y=setmetatable({v=9},m) return x==y", ExVal::Bool(false));
    // `>` / `>=` evaluate as swapped `<` / `<=`, so __lt/__le drive them too.
    valeq!("local m={__lt=function(a,b) return a.v<b.v end} local x=setmetatable({v=5},m) local y=setmetatable({v=3},m) return x>y", ExVal::Bool(true));
    valeq!("local m={__le=function(a,b) return a.v<=b.v end} local x=setmetatable({v=5},m) local y=setmetatable({v=5},m) return x>=y", ExVal::Bool(true));
}

#[test]
fn reference_equality() {
    // Same table/closure compares equal by identity; distinct tables do not.
    valeq!("local a={} return a==a", ExVal::Bool(true));
    valeq!("local a={} local b={} return a==b", ExVal::Bool(false));
    valeq!("local function f() end local g=f return f==g", ExVal::Bool(true));
}

#[test]
fn concat_metamethod() {
    valeq!(r#"local m={__concat=function(a,b) return "z" end} local x=setmetatable({},m) return x.."!""#, ExVal::String("z".to_string()));
}

#[test]
fn newindex_metamethod() {
    valeq!(
        "local store={} local t=setmetatable({},{__newindex=function(tb,k,v) store[k]=v end}) t.x=42 return store.x",
        ExVal::Integer(42)
    );
}

#[test]
fn index_function_metamethod() {
    valeq!(
        r#"local t=setmetatable({},{__index=function(tb,k) return 99 end}) return t.anything"#,
        ExVal::Integer(99)
    );
}

// ---- function-valued __index / __newindex ---------------------------------------

#[test]
fn index_function_receives_table_and_key() {
    valeq!(
        r#"local t = setmetatable({}, {__index = function(tb, k) return k .. "!" end}) return t.name"#,
        ExVal::String("name!".to_string())
    );
    valeq!(
        "local t t = setmetatable({}, {__index = function(tb, k) return tb == t end}) return t.x",
        ExVal::Bool(true)
    );
    valeq!(
        "local t = setmetatable({}, {__index = function(tb, k) return k * 2 end}) return t[21]",
        ExVal::Integer(42)
    );
}

#[test]
fn index_function_only_runs_for_missing_keys() {
    valeq!(
        "local calls = 0
         local t = setmetatable({a = 1}, {__index = function(tb, k) calls = calls + 1 return 0 end})
         local s = t.a + t.b + t.a + t.c
         return s * 10 + calls",
        ExVal::Integer(22)
    );
}

#[test]
fn index_function_can_return_functions_and_tables_by_identity() {
    // the common "method table" dispatch: __index hands back a function
    valeq!(
        "local methods = {double = function(self) return self.v * 2 end}
         local obj = setmetatable({v = 21}, {__index = function(tb, k) return methods[k] end})
         return obj:double()",
        ExVal::Integer(42)
    );
    valeq!(
        "local shared = {}
         local t = setmetatable({}, {__index = function() return shared end})
         t.anything.n = 5
         return shared.n + (t.a == t.b and 1 or 0)",
        ExVal::Integer(6)
    );
}

#[test]
fn index_function_through_a_table_chain() {
    valeq!(
        "local base = setmetatable({}, {__index = function(tb, k) return 7 end})
         local derived = setmetatable({}, {__index = base})
         return derived.missing",
        ExVal::Integer(7)
    );
}

#[test]
fn index_function_with_rawget_and_caching() {
    valeq!(
        "local computed = 0
         local t = setmetatable({}, {__index = function(tb, k)
             computed = computed + 1
             local v = k * k
             rawset(tb, k, v)
             return v
         end})
         local s = t[4] + t[4] + t[5]
         return s * 10 + computed + (rawget(t, 9) == nil and 100000 or 0)",
        ExVal::Integer(100572)
    );
}

#[test]
fn index_function_errors_propagate() {
    match simple("local t = setmetatable({}, {__index = function(tb, k) error('no field ' .. k) end}) return t.zap") {
        ExVal::String(s) => assert!(s.contains("no field zap"), "{s}"),
        other => panic!("expected an error, got {other:?}"),
    }
}

#[test]
fn index_function_keeps_the_callers_locals_intact() {
    valeq!(
        "local function f()
             local a, b, c = 1, 2, 3
             local t = setmetatable({}, {__index = function(tb, k) local x, y, z = 9, 9, 9 return x + y + z end})
             local got = t.q
             return a + b + c + got
         end
         return f()",
        ExVal::Integer(33)
    );
}

#[test]
fn newindex_function_receives_table_key_value() {
    valeq!(
        "local log = {}
         local t = setmetatable({}, {__newindex = function(tb, k, v) log[#log + 1] = k .. '=' .. v end})
         t.a = 1
         t.b = 2
         t[3] = 'x'
         return table.concat(log, ',') .. ':' .. tostring(rawget(t, 'a'))",
        ExVal::String("a=1,b=2,3=x:nil".to_string())
    );
}

#[test]
fn newindex_only_runs_for_absent_keys() {
    valeq!(
        "local calls = 0
         local t = setmetatable({a = 1}, {__newindex = function(tb, k, v) calls = calls + 1 rawset(tb, k, v) end})
         t.a = 5      -- present: plain assignment
         t.b = 6      -- absent: handler, which rawsets it
         t.b = 7      -- now present
         return t.a * 100 + t.b * 10 + calls",
        ExVal::Integer(571)
    );
}

#[test]
fn newindex_table_redirects_the_assignment() {
    valeq!(
        "local store = {}
         local t = setmetatable({}, {__newindex = store})
         t.x = 42
         return store.x + (rawget(t, 'x') == nil and 1 or 0)",
        ExVal::Integer(43)
    );
}

#[test]
fn newindex_applies_to_compound_and_multiple_assignment() {
    valeq!(
        "local n = 0
         local t = setmetatable({}, {__index = function() return 10 end,
                                     __newindex = function(tb, k, v) n = n + v end})
         t.a += 5
         t.b, t.c = 1, 2
         return n",
        ExVal::Integer(18)
    );
}

#[test]
fn read_only_table_pattern() {
    match simple(
        "local function readonly(src)
             return setmetatable({}, {__index = src, __newindex = function(t, k) error('read-only: ' .. k) end})
         end
         local cfg = readonly({size = 3})
         local before = cfg.size
         cfg.size = 4
         return before",
    ) {
        ExVal::String(s) => assert!(s.contains("read-only: size"), "{s}"),
        other => panic!("expected an error, got {other:?}"),
    }
}

#[test]
fn pcall_returns_tables_and_functions_by_identity() {
    valeq!(
        "local t = {}
         local ok, got = pcall(function() return t end)
         return ok and got == t",
        ExVal::Bool(true)
    );
    valeq!(
        "local ok, f = pcall(function() return function() return 5 end end)
         return f()",
        ExVal::Integer(5)
    );
}

#[test]
fn runaway_reentry_is_an_error_not_a_crash() {
    match simple("local t t = setmetatable({}, {__index = function(tb, k) return tb[k] end}) return t.x") {
        ExVal::String(s) => assert!(s.contains("stack overflow"), "{s}"),
        other => panic!("expected an error, got {other:?}"),
    }
    match simple("local t = setmetatable({}, {__newindex = function(tb, k, v) tb[k] = v end}) t.x = 1 return 1") {
        ExVal::String(s) => assert!(s.contains("stack overflow"), "{s}"),
        other => panic!("expected an error, got {other:?}"),
    }
}

#[test]
fn inherited_field_in_the_middle_of_a_chain() {
    // `obj.cfg.size`: `cfg` lives on the class and is found through __index
    valeq!(
        "local Class = {cfg = {size = 3}}
         Class.__index = Class
         local obj = setmetatable({}, Class)
         obj.cfg.size = obj.cfg.size + 1
         return Class.cfg.size",
        ExVal::Integer(4)
    );
}

#[test]
fn call_metamethod() {
    // the table is the first argument; every way of calling reaches the handler
    valeq!(
        r#"
        local C = setmetatable({base = 100}, {__call = function(self, a, b) return self.base + a + b end})
        local function spread(...) return C(...) end
        local function tail(a) return C(a, 1) end
        local t = {f = C}
        return C(1, 2) + spread(10, 20) + tail(4) + t.f(5, 5) + C(0, 0)
    "#,
        ExVal::Integer(103 + 130 + 105 + 110 + 100)
    );
    // results spread like a plain call's
    valeq!(
        r#"
        local P = setmetatable({}, {__call = function(_, a) return a, a * 2 end})
        local x, y = P(4)
        return x + y
    "#,
        ExVal::Integer(12)
    );
    // no arguments, through pcall, and a native handler (`quat`)
    valeq!(
        r#"
        local Z = setmetatable({}, {__call = function(self) return 7 end})
        local ok, v = pcall(Z)
        return Z() + v + (ok and 1 or 0)
    "#,
        ExVal::Integer(15)
    );
}

#[test]
fn a_table_without_call_is_still_not_callable() {
    let mut vm = silt_lua::Lua::new_with_standard();
    let r = vm.run(None, "local t = setmetatable({}, {}) return t()", &mut silt_lua::Compiler::new());
    assert!(r.unwrap_err().to_string().contains("not callable"));
}
