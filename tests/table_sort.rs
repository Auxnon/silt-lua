//! `table.sort` (Interval handoff D1).

use silt_lua::{Compiler, ExVal, Lua};

fn run(src: &str) -> ExVal {
    Lua::new_with_standard()
        .run(None, src, &mut Compiler::new())
        .map_err(|e| e.to_string())
        .unwrap()
}

fn s(v: &str) -> ExVal {
    ExVal::String(v.into())
}

#[test]
fn sorts_numbers_and_strings_by_default() {
    assert_eq!(
        run("local t = {5, 3, 9, 1, 7, 2, 8, 6, 4, 10, 15, 12, 11, 14, 13} table.sort(t) return table.concat(t, ',')"),
        s("1,2,3,4,5,6,7,8,9,10,11,12,13,14,15")
    );
    assert_eq!(
        run("local t = {3.5, 1, 2.25, -1} table.sort(t) return table.concat(t, ',')"),
        s("-1,1,2.25,3.5")
    );
    assert_eq!(
        run("local t = {'pear', 'apple', 'fig', 'Banana'} table.sort(t) return table.concat(t, ',')"),
        s("Banana,apple,fig,pear")
    );
}

#[test]
fn sorts_with_a_comparator() {
    assert_eq!(
        run("local t = {} for i = 1, 40 do t[i] = i end
             table.sort(t, function(a, b) return a > b end)
             return t[1] * 100 + t[40]"),
        ExVal::Integer(40 * 100 + 1)
    );
}

#[test]
fn equal_keys_keep_their_order() {
    assert_eq!(
        run("local r = {} for i = 1, 30 do r[i] = {k = i % 3, id = i} end
             table.sort(r, function(a, b) return a.k < b.k end)
             local out = {} for i = 1, 6 do out[i] = r[i].id end
             return table.concat(out, ',')"),
        s("3,6,9,12,15,18")
    );
}

#[test]
fn empty_and_single() {
    assert_eq!(run("local t = {} table.sort(t) return #t"), ExVal::Integer(0));
    assert_eq!(run("local t = {'x'} table.sort(t) return t[1]"), s("x"));
}

#[test]
fn comparing_mismatched_types_is_an_error() {
    assert_eq!(run("return (pcall(table.sort, {1, 'x', 2}))"), ExVal::Bool(false));
}

#[test]
fn comparator_errors_propagate() {
    assert_eq!(
        run("local ok, e = pcall(table.sort, {3, 2, 1}, function() error('boom') end) return e"),
        s("boom")
    );
}

#[test]
fn an_inconsistent_comparator_does_not_crash() {
    assert_eq!(
        run("local u = {} for i = 1, 200 do u[i] = (i * 7919) % 200 end
             table.sort(u, function() return true end)
             return #u"),
        ExVal::Integer(200)
    );
}

#[test]
fn the_comparator_may_read_the_table() {
    assert_eq!(
        run("local t = {3, 1, 2}
             table.sort(t, function(a, b) local _ = #t + t[1] return a < b end)
             return table.concat(t, ',')"),
        s("1,2,3")
    );
}

#[test]
fn a_non_function_comparator_is_an_error() {
    assert_eq!(run("return (pcall(table.sort, {2, 1}, 5))"), ExVal::Bool(false));
}
