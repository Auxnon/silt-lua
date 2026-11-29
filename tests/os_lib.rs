//! The `os` table (Interval handoff D3): just `clock` and `time`.

use silt_lua::{Compiler, ExVal, Lua};

fn run(src: &str) -> ExVal {
    Lua::new_with_standard()
        .run(None, src, &mut Compiler::new())
        .map_err(|e| e.to_string())
        .unwrap()
}

#[test]
fn os_clock_and_time() {
    assert_eq!(
        run("local a = os.clock() local b = os.clock()
             return type(a) == 'number' and a >= 0 and b >= a
                and math.floor(os.time()) == os.time() and os.time() > 1700000000"),
        ExVal::Bool(true)
    );
    // `clock()` stays as it was
    assert_eq!(run("return type(clock())"), ExVal::String("number".into()));
}
