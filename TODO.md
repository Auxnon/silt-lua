# TODO

## `pairs` over a large hash part is quadratic

`Table::next_entry` (src/table.rs) resumes a traversal by scanning the hash part
from the start for the previous key, so `next` is O(n) and a full `pairs` walk
over n hash keys is O(n²). 50k keys took over a minute in a debug build
(`tests/table_memory.rs` keeps its `pairs` test at 5k keys for this reason). The
array part is unaffected.

Options:
- **`indexmap`** for the hash part: `get_index_of(key)` gives the position in
  O(1) and iteration is by index. Dead keys (`t[k] = nil` keeps the key) mean no
  removals mid-traversal, so the order stays stable. It touches every table
  lookup (an extra indirection), so it needs the full benchmark A/B.
- hashbrown's `raw` feature (`RawTable::find` → bucket index, resume from
  there): fast, but needs `unsafe` bucket access, which the project avoids.
- A cursor cached on the table (last key + position) for the common
  one-traversal-at-a-time case, falling back to the scan otherwise.

## Lua differences around multiple values

Found while fixing `return a, f()` / `{f()}` (now spread as in Lua):

- **`pcall` passes back one result.** `pcall(f)` gives `true, 1` where Lua gives
  `true, 1, 2`. `call_protected` runs the function as its own root run, which
  returns a single value; it would need the root RETURN to hand back all of them.
- **A function that ends without `return`, or with a bare `return`, gives one
  `nil`**, where Lua gives no values: `select('#', f())` is 1, not 0.
- **A call takes at most 255 arguments.** Frames record the count in a byte
  (`CallFrame::call_arity`), so spreading more (`g(table.unpack(t))` with a
  long `t`) is an error ("too many arguments to a call"). Widening it touches
  the call path and needs the benchmark A/B.
- **A generic `for` only takes native iterators** (`pairs`, `ipairs`, ...): a Lua
  closure as the iterator is "not yet supported".
- **`string.byte(s, i, j)` returns only the first byte**; Lua returns one per
  position.

## Natives returning several values allocate

A native returning more than one value (`vec:unpack()`, `table.unpack`, a tuple
`ToLuaMulti`) hands back `NativeReturn::Multi(Vec)`, one allocation per call.
An inline variant (`Numbers(u8, [f32; 4])`, or `[Value; 4]`) was tried for
`unpack`: any third variant, even one that doesn't grow the enum, cost 3-5% of
instructions on every benchmark through the dispatch loop's code generation.
A push-based return (the native writes onto the VM stack) avoids the enum. In
practice the allocation is a small part: `local x, y, z = v:unpack()` measured
about 840 instructions per loop pass against about 700 for `v.x, v.y, v.z`.

## Vector field reads are slow

`v.x` costs about 230 instructions: `vector_field` matches the key as a string on
every read. Resolving `.x/.y/.z/.w` to an index at compile time (or a dedicated
opcode) would cut it to a handful, and helps destructuring, which compiles to
field reads.

## Destructuring follow-ups

- **Nested patterns** (`local {pos = {x, y}} = e`) are an error for now.
- **Defaults** (`local {x = px or 0}`-style) aren't supported.
- **Arrow parameter types are dropped**: `(a: number, b: string) -> …` parses the
  types but only the first is recorded, and none in a pattern parameter list
  (named `function` parameters are fine).
- **The LSP doesn't know arrow parameters**, plain or pattern: `(a) -> a` shows
  `a` as an unknown global.

## Dispatch-loop layout

Adding an opcode arm can move unrelated benchmarks by about 2% in instruction
count: with `TABLE_GET_BY_CONSTANT` live, some handlers loop back through an
extra bounds check on `ip` before the jump table (`fib`, `while_loop` +1.9%
instructions). Timed it is noise (fib -1.8%, while_loop +0.0%), so it was
accepted for the 15-30% gain on field reads.
