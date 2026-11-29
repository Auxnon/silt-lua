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
- **`g(..., x)` is a compile error**; Lua passes the first vararg there.
