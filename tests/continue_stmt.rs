//! `continue` in while / numeric for / generic for / repeat loops.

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
fn numeric_for_skips_the_rest_of_the_body() {
    string(
        "local out = {}
         for i = 1, 5 do
             if i == 2 then continue end
             out[#out + 1] = i
         end
         return table.concat(out, ',')",
        "1,3,4,5",
    );
}

#[test]
fn numeric_for_with_body_locals() {
    string(
        "local out = {}
         for i = 1, 6 do
             local a = i * 10
             local b = a + 1
             if i % 2 == 0 then continue end
             local c = b + 1
             out[#out + 1] = c
         end
         return table.concat(out, ',')",
        "12,32,52",
    );
}

#[test]
fn numeric_for_without_body_locals_and_step() {
    int("local n = 0 for i = 10, 1, -1 do if i > 3 then continue end n = n + i end return n", 6);
    // continue as the whole body
    int("local n = 0 for i = 1, 3 do continue end return n", 0);
}

#[test]
fn while_loop() {
    string(
        "local out = {}
         local i = 0
         while i < 6 do
             i = i + 1
             local sq = i * i
             if sq % 2 == 0 then continue end
             out[#out + 1] = sq
         end
         return table.concat(out, ',')",
        "1,9,25",
    );
}

#[test]
fn generic_for_loop() {
    string(
        "local out = {}
         for i, v in ipairs({'a', 'b', 'c', 'd'}) do
             local up = string.upper(v)
             if v == 'b' or v == 'd' then continue end
             out[#out + 1] = up .. i
         end
         return table.concat(out, ',')",
        "A1,C3",
    );
    int(
        "local n = 0
         for k, v in pairs({a = 1, b = 2, c = 3}) do
             if k == 'b' then continue end
             n = n + v
         end
         return n",
        4,
    );
}

#[test]
fn repeat_until_continue_jumps_to_the_condition() {
    string(
        "local out = {}
         local i = 0
         repeat
             i = i + 1
             if i == 2 then continue end
             out[#out + 1] = i
         until i >= 4
         return table.concat(out, ',')",
        "1,3,4",
    );
    // a continue that would loop forever if it skipped the condition
    int("local i = 0 repeat i = i + 1 if true then continue end until i >= 3 return i", 3);
}

#[test]
fn repeat_until_with_body_locals_around_the_continue() {
    string(
        "local out = {}
         local i = 0
         repeat
             i = i + 1
             local a = i * 2
             if i == 2 then continue end
             local b = a + 1
             out[#out + 1] = b
         until i >= 4
         return table.concat(out, ',')",
        "3,7,9",
    );
}

#[test]
fn nested_loops_continue_the_innermost() {
    string(
        "local out = {}
         for i = 1, 3 do
             for j = 1, 3 do
                 if j == 2 then continue end
                 out[#out + 1] = i .. j
             end
             if i == 2 then continue end
             out[#out + 1] = 'x'
         end
         return table.concat(out, ' ')",
        "11 13 x 21 23 31 33 x",
    );
}

#[test]
fn continue_from_nested_blocks_unwinds_their_locals() {
    int(
        "local total = 0
         for i = 1, 10 do
             local a = i
             do
                 local b = a * 2
                 if b > 10 then
                     local c = b
                     continue
                 end
             end
             local d = a + 100
             total = total + d
         end
         local after = 7
         return total + after",
        522,
    );
}

#[test]
fn continue_and_break_together() {
    string(
        "local out = {}
         for i = 1, 10 do
             if i % 2 == 0 then continue end
             if i > 7 then break end
             out[#out + 1] = i
         end
         return table.concat(out, ',')",
        "1,3,5,7",
    );
}

#[test]
fn closures_capture_per_iteration_across_continue() {
    string(
        "local fns = {}
         for i = 1, 4 do
             local x = i * 10
             fns[#fns + 1] = function() return x end
             if i == 2 then continue end
             local y = x + 1
             fns[#fns + 1] = function() return y end
         end
         local out = {}
         for _, f in ipairs(fns) do out[#out + 1] = f() end
         return table.concat(out, ',')",
        "10,11,20,30,31,40,41",
    );
}

#[test]
fn locals_after_the_loop_keep_their_slots() {
    int(
        "local function f()
             local a, b = 1, 2
             for i = 1, 5 do
                 local t = i
                 if i < 4 then continue end
                 a = a + t
             end
             local c = 100
             return a + b + c
         end
         return f()",
        112,
    );
}

#[test]
fn continue_inside_a_function_in_a_loop_is_not_the_loops() {
    // a `continue` in a nested function body belongs to that function, where there is no loop
    assert!(run("for i = 1, 3 do local f = function() continue end end").is_err());
    assert!(run("for i = 1, 3 do local f = function() break end end").is_err());
}

#[test]
fn continue_outside_a_loop_is_a_compile_error() {
    assert!(run("continue").is_err());
    assert!(run("local function f() continue end").is_err());
    assert!(run("if true then continue end").is_err());
}

#[test]
fn continue_is_still_usable_as_a_name() {
    int("local continue = 5 return continue + 1", 6);
    int("local t = {continue = 2} return t.continue", 2);
    int("local continue = 1 for i = 1, 3 do continue = continue + i end return continue", 7);
    int("local function continue(x) return x * 2 end local n = 0 for i = 1, 2 do n = n + continue(i) end return n", 6);
}

#[test]
fn captured_loop_variable_with_continue() {
    string(
        "local fns = {}
         for i = 1, 4 do
             fns[i] = function() return i end
             if i % 2 == 0 then continue end
             local pad = i
         end
         local out = {}
         for _, f in ipairs(fns) do out[#out + 1] = f() end
         return table.concat(out, ',')",
        "1,2,3,4",
    );
    string(
        "local fns = {}
         local i = 0
         while i < 3 do
             i = i + 1
             local v = i * 2
             fns[i] = function() return v end
             if i == 2 then continue end
             local w = v
         end
         return fns[1]() .. fns[2]() .. fns[3]()",
        "246",
    );
}
