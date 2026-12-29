## v0.4.0

Many changes since 0.3.0; this lists what a host or script will notice. Versions
before 0.4.0 were never tagged, so earlier entries are incomplete.

### Breaking

- `print` writes plain Lua output: values tab-separated, no `> ` prefix, strings unquoted.
- Floats print as Lua 5.4 does: `2.0` (not `2`), `%.14g` otherwise.
- `local x = x` reads the outer `x`; a local is in scope only after its statement.
- Strings are garbage-collected and `Value` is `Copy`; build strings with `vm.new_string(mc, s)` (lowercase `Value::string` is gone).
- `Table::new` takes the GC `Metrics`, so table storage counts toward collection.

### Added

- `wgsl` feature: compile a live Lua function, and those it calls, to WGSL (`silt_lua::wgsl`),
  vectors and quats included.
- Destructuring: `local {x, y = py} = v` by field name, `local [a, b] = t` by position,
  also after `:=` and `=`, as `for` variables and as function and arrow parameters.
  Compiles to plain field reads; names can be typed.
- `v:unpack()` / `vec.unpack(v)`: a vector's components as separate values.
- Ray tests in the `vec` library, on a ray given as two vec3s (origin, direction):
  `ray_plane`, `ray_sphere`, `ray_box`, `ray_triangle`, each returning the distance
  `t` or nil; plus `reflect` and `lerp`.
- Type checks follow multiple return values by position: `local a: A, b: B = f()`,
  `a, b = f()`, `g(x, f())` and `return f()` check each of f's declared results, and
  `(): (number, ...string)` declares a variadic tail (`---@return T ...` in library files).
- `table.sort` with an optional comparator (stable).
- `os.clock` and `os.time`.
- The `js-clock` feature: on wasm32-unknown-unknown, `clock`, `os.clock` and `os.time`
  read JavaScript's clocks. For programs that embed silt; `wasm` implies it.
- Number literals: exponents, hex integers and hex floats; decimal integers past 64 bits become floats.
- String escapes: `\ddd`, `\xHH`, `\u{...}`, `\z`.
- The `silt` CLI runs several files in order in one VM (`silt a.lua b.lua`), exiting 1 on an error.
- Per-file hot-swap, `call_site`, `string.gmatch`, float keys, long strings.
- `VM::call_global`, the `snippet` type, Luau-style unions and annotated globals, LSP library files.
- LSP: arrow function parameters (plain and patterns) are scoped definitions, with
  hover, go-to-definition and completion; `v.` on a vector completes its components,
  and `v.x` infers as a number.

### Changed

- Field reads with a `.name` key (`t.x`, `v.x`) run as one instruction, and vector
  components are found without string compares: field-heavy loops run 15-30% faster.

### Fixed

- A `for` inside a `repeat`, or before a `break` in an outer loop, corrupted the stack: wrong
  values or a panic. Every `for` also used up 3 of its function's 255 locals for good.
- A call or `...` ending a longer list spreads all its values, as in Lua:
  `return a, f()`, `return ...`, `return a, ...` and `{a, f()}` used to keep one
  (`return ...` returned the function itself). Parentheses cut to one value
  (`(f())`, `(...)`), and `return (f())` is no longer a tail call. `f()()` no
  longer passes f's extra results to the function it returns.
- Multiple assignment to fields and indexes: `t.x, t.y = 1, 2`, `t[i], t[j] = t[j], t[i]`
  and mixes like `a, t.x = …` used to stop with "Cannot perform table operations on a
  non-table value". Receivers and keys are evaluated first, then the values, then the
  assignments, as in Lua.
- `:=` short declarations work (they failed on every use), including `a, b := …`.
- With implicit returns on, a function ending in an assignment returned junk (the
  function itself, the table, or the new value); it now returns nothing.
- `return f()` with a native `f` (`return table.unpack(t)`) returns all its results.
- Spreading a long native result (`table.unpack` of hundreds of values) no longer
  overflows the stack; more than 255 arguments to one call is a clear error.
- `...` before the end of a list gives its first value, as in Lua: `g(..., x)`
  used to be a compile error, and `local a, b = ..., 9` took two varargs.

- `return f()` in a function declaring several results no longer reports a missing
  `nil` value; `(...number)` in a function type no longer reads `number` as a parameter.

- Table constructors of any size (values are flushed in batches of 50).
- Repeated number literals share a constant, so large data files compile.
- `pairs` can clear fields while iterating; emptied tables shrink.
- `table.insert`/`table.remove` on tables grown by index.

## v0.1.1

- Fixed a huge bug with scope and some missing control flow logic with `if` statements
- Reworked numeric `for` statements with new OpCode to properly scope the iterator so upvalues close at the end of each iteration. Generic `for` still WIP!
- test coverage baked into the lib test modules now. Covers some basic and some complex features including closures, but more is still needed

## v0.1

- First release!
- Basic lua syntax compliance
- Stack based, reference counted memory management
