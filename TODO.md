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

## A trailing call keeps only its first result in `return a, f()` and `{f()}`

Lua spreads a call that ends a list into all of its results. silt does that for
`local a, b = f()`, assignments, a call's last argument, and a lone `return f()`
(a tail call), but not when a `return` lists other values first or for a table
constructor:

```lua
local function f() return 1, 2 end
local function g() return 0, f() end
print(select('#', g()))   -- Lua 3, silt 2
print(#{f()})             -- Lua 2, silt 1
```

The type checker models what silt does today (f gives one value in those spots),
so fixing this needs the matching change in `src/compiler/typecheck.rs`: RETURN
and TABLE_BUILD would take an open tail the way CALL does.
