//! A `for` keeps three hidden locals. Once it ends they are gone, also for whatever
//! counts locals to know how much to pop: a `break` or `repeat` around it.
use silt_lua::{simple, ExVal};

fn list(src: &str) -> String {
    match simple(src) {
        ExVal::String(s) => s,
        other => panic!("{src}\n{other:?}"),
    }
}

#[test]
fn break_after_a_for() {
    for each in ["for i = 1, 2 do end", "for k, v in pairs({1}) do end"] {
        let src = format!(
            "local function f(a)
                 while true do {each} break end
                 local x, y, z = 1, 2, 3
                 return a .. x .. y .. z
             end
             return f(7)"
        );
        assert_eq!(list(&src), "7123");
    }
}

#[test]
fn repeat_around_a_for() {
    for each in ["for i = 1, 2 do end", "for k, v in pairs({1}) do end"] {
        let src = format!(
            "local function f(a)
                 local n = 0
                 repeat n = n + 1 local k = n * 2 {each} until k >= 6
                 local x = 5
                 return a .. n .. x
             end
             return f(7)"
        );
        assert_eq!(list(&src), "735");
    }
}

#[test]
fn a_for_gives_its_locals_back() {
    // more than 255 / 3 loops, one after the other
    let src = format!("local n = 0 {} return tostring(n)", "for i = 1, 1 do n = n + i end ".repeat(100));
    assert_eq!(list(&src), "100");
}
