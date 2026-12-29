

# Silt-Lua, a Lua superset interpreter in 100% rust

This project was originally created to answer a problem with the current rust landscape in lacking a complete lua interpreter solution written in 100% rust. That may not necessarily be true anymore. In fact, you probably want Kyren's [piccolo](https://github.com/kyren/piccolo), which is a much more robust Lua interpreter with less overhead. This project also uses Kyren's [gc-arena](https://github.com/kyren/gc-arena) for garbage collection. Even still, the existing implementations at the time the project started were missing crucial features and optimizations to satisfy the requirements of my closed source project [Petrichor64](https://makeavoy.itch.io/petrichor64). I considered shelving the project but I have too much I'd like to extend the language with, plus writing an interpreter is just plain fun.

Core focus of the library is a basic interpreter with minor overhead and relative speed comparison to standard lua. The goal is for a perfect wasm32-unknown-unknown target build. No emscripten necessary! UserData will mirror traits used by the mlua and rlua crates to allow easy drop in.

Secondary goals are CLI, LSP, and as much standard library compliance as possible. There's also a concern for safety, as a number of unsafe code is present in the VM. In the future a safe and unsafe version of the VM will be hidden under a feature flag, on the assumption the unsafe version will operate marginally faster. Exact benchmarks will have to be determined.

There's also desire to add some custom non-lua syntax pulling syntactic sugar from other languages, such as allowing for `!=`, typing, and maybe even arrow functions. This superset of lua will fall under a feature flag and by default be disabled as who really wants my opinionated concept of a programming language? This superset satisfies personal requirements but I'm open to requests if an interest is shown. Even if this superset is enabled it will not conflict with standard lua.

This library has been written from the ground up with observations of the lua language and documentation. Source code has not been referenced so naturally the VM will always have some noticeable differences that will hopefully be ironed out eventually. This includes the byte code, as lua now operates under wordcode to work with it's register based VM. Feel free to submit an issue for anything particularly glaring. This project is a learning exercise so there is a good deal of naive approaches I'm taking to make this a reality.

## Running

The `silt` command is the `cli/` package of this workspace (the library itself has no binary or terminal dependencies):

```sh
just install                     # = cargo install --path cli; the REPL, `silt lsp` and vectors are built in
```

The `silt` binary takes either a file path or an inline program:

```sh
silt path/to/script.lua          # run a file
silt --run "return 1 + 2"        # run a string directly (prints 3)
silt -r 'print("hi")'            # short flag
silt --help                      # usage (alias: -h)
```

With `--run`/`-r`, everything after the flag is treated as the Lua source (quote it so your shell passes it as one argument). The final returned value is printed after a separator line.

### REPL

`silt` with no arguments (or `silt repl`) starts an interactive REPL in the style of Luau's:

```sh
silt                 # or: silt --theme ocean
```

- Expressions print their value (`> 1 + 2` → `3`, tables expanded); anything else runs as a statement. Globals persist between inputs; locals last for the input that declares them, as in Luau.
- Live syntax highlighting, and type errors before anything runs (with `typing`).
- An unfinished block, bracket or expression continues on a `┆` line, auto-indented one level per open block (a nested function goes two in); `end`, `}`, `else` … step back out. An empty line runs it anyway.
- <kbd>Tab</kbd> indents on a blank continuation line, and otherwise completes keywords, the standard library and globals defined earlier in the session; history is kept in `$XDG_STATE_HOME/silt/history`.
- `:help`, `:theme [name]`, `:reset`, `:clear`, `:quit`.
- Themes are Charm-style palettes from [ratatui-cheese](https://github.com/shashanktomar/ratatui-cheese): `charm` (default), `dark`, `light`, `ocean`, `sunset` — pick with `--theme`, `SILT_THEME`, or `:theme`. `NO_COLOR` turns colour off; piped input runs as a script.

The REPL lives in the `cli/` package (`cli/src/repl/`) with its dependencies (`reedline`, `nu-ansi-term`); the `silt-lua` library doesn't depend on them, so embedders and wasm builds never compile them.

## Limitations

> **Conformance status & roadmap:** see [`PLAN.md`](./PLAN.md) for the full audited list of
> working features, known bugs (with reproductions and root-cause pointers), the missing
> standard library, tail-call-optimization notes, and the stack-vs-register VM analysis. The
> test suite under `tests/` encodes the target behavior — broken features have `#[ignore]`d
> tests tagged with the relevant `PLAN.md` section.

- Built as a stack based VM, not register based, this will change eventually.
- Multiple returns is still WIP
- Currently lacks a true garbage collector for the time being, some objects use basic reference counting but nothing sophisticated. This means it's **currently possible to create memory leaks in the VM with self-referencing structures liked linked lists**, but simple scripts and config loading should have no issues. Memory "leaks" will still drop when the VM instance is dropped.
- The stack is not well maintained yet. Aside from lack of a complete safety guarantee at this time, some values MAY remain on the stack after being popped. These values are not forgotten and can be overwrote and dropped. Extensive testing is still needed. Despite this there's a program that peaks in usage will keep that memory it's full run. This is being looked into as the feature flags for safety levels are added.
- Metamethods are still WIP. On tables, `__index` and `__newindex` (each a table or a function), the arithmetic operators, `__concat`, `__eq`, `__lt` and `__le` are wired; `tests/metatables.rs` pins what works
- Tables keep the sequence `1..n` in a dense array part and other keys in a hash part (as PUC-Lua does); `#t` is the array border. A table with holes may report any border, as in Lua.
- Standard library is partial. Present: `print`, `clock`, `type`, `tostring`, `tonumber`, `assert`, `error`, `pcall`, `select`, `next`, `pairs`, `ipairs`, `setmetatable`, `getmetatable`, `rawget`, `rawset`; `math.floor/ceil/abs/sqrt/sin/cos/tan/asin/acos/atan/exp/log/fmod/modf/min/max/random/randomseed` plus `pi`, `huge`, `maxinteger`, `mininteger` (`math.atan(y[, x])` takes the optional second argument of Lua 5.4, `math.log(x[, base])` an optional base); `string.len/sub/upper/lower/rep/reverse/byte/char/format/find/match/gsub/gmatch`; `table.insert/remove/concat/unpack/sort` (`table.sort(t[, cmp])` is a stable sort of `1..#t`; `cmp(a, b)` returns true when `a` goes first and may be a script or native function). There is no `os`, `io`, `require` or coroutine library. Use `register_native_function` on the VM instance to fill gaps; registering a name that already exists replaces it.

## WebAssembly

A simple wasm module example can be compiled via wasm-pack. Print calls a global jprintln function if one exists. The standard library builds and runs on `wasm32-unknown-unknown` without the `wasm` feature too: there `clock()` returns 0 (it reads JavaScript's `Date.now()` with the feature) and `print` goes nowhere, so an embedder supplies its own by registering natives of the same names after loading the standard library: `lua.enter(|vm, mc| vm.register_native_function(mc, "clock", my_clock))`. A live example can be viewed at [MakeAvoy.com](https://MakeAvoy.com/#code)

## Optional Additions (feature flags)

Keep in mind these may be polarizing and an LSP will flag them as an error

- `"bang"` Bang usage ! for not or not equal (~=) can be used if you're hard pressed to not use them like I am. They do not replace not or ~=, only act as builtin aliases
- `"under-number"` Numbers can include underscores which are ignored characters used for readability, borrowed right from rust
- `"short-declare"` Stolen right from Go you can now declare a local variable with `:=` such as `a := 2`, or several: `a, b := f()`. It means exactly `local a, b = f()`, and only starts a statement.
- Destructuring (always on): take a value apart into locals. `{…}` takes fields by name and `[…]` takes `t[1]`, `t[2]`, …; renaming mirrors the table constructor (`{key = name}`), and each name can carry a type:
  ```lua
  local {floor, sqrt} = math              -- local floor, sqrt = math.floor, math.sqrt
  local {x, y, z} = position              -- tables, vectors, userdata with fields
  local {hp = health, name: string} = enemy
  local [first, second] = pair
  {x, y} := v                             -- with short-declare
  {x, y} = v                              -- assigns existing variables
  for _, {x, y} in ipairs(points) do … end
  local function len({x, y}) return sqrt(x * x + y * y) end
  local area = ({w, h}) -> w * h
  ```
  A pattern compiles to the field reads it stands for (`local {x} = v` is `local x = v.x`), so it costs nothing extra. Patterns don't nest yet. A `[` that starts a new line and ends in `=` is a pattern, not an index into the line above.
- <del>`"implicit-return"` Blocks and statements will implicitly return the last value on the stack unless ending in a `;`</del>
- <del> Top of file flags like --!local force implicit declaration to assign to the current scope instead of at the global level. You can still always declare globals anywhere via the keyword "global", python style </del>
- `"arrow"` Arrow functions: `x -> x + 1` (single param, bare), `(a, b) -> a + b` (multiple params, parenthesized). The body is a single expression, or a `do … end` block for multiple statements; either way the body is **always implicitly returned** (regardless of the `implicit-return` flag). They are first-class expressions — assign them, pass them as arguments, curry them (`x -> y -> x + y`), or call inline (`((x) -> x*x)(9)`). A comma ends an arrow body, so `f(x -> x*2, 5)` passes the arrow and `5` as two arguments.
- `continue` (always on) skips to the next iteration of the innermost `while`, numeric or generic `for`, or `repeat` loop (in a `repeat` it jumps to the `until` condition; a body local declared after the `continue` reads as `nil` there). It is contextual, as in Luau: `continue` is still an ordinary name when used like one (`continue = 1`, `t.continue`, `continue(x)`). Outside a loop the statement is a compile error.
- `"compound-assignment"` Luau-style compound assignment operators: `+=` `-=` `*=` `/=` `//=` `%=` `^=` `..=`. `x op= e` is shorthand for `x = x op e` and evaluates the target once. Works on locals, upvalues, globals, and table fields/indexes (`t.x += 1`, `t[k] *= 2`, `self.count += 1`).
- `"typing"` (off by default) Luau-style gradual static typing, checked at **compile time** with zero runtime cost: `local x: number`, `global x: number` (checked on every later assignment), typed params and return types (`function f(a: number): string`), `T?`, unions `A | B` (a leading `|` is allowed), singleton types `"up" | "down"` and `true`/`false`, table shapes `{x: number}` / `{T}` / `{[K]: V}`, function types `(T) -> R`, `type Name = T` aliases (usable before their definition), and narrowing in `if x then` / `if x ~= nil` / `if type(x) == "…"` (on a union the `else` branch keeps the remaining members; assignments are checked against the declared type). Nonstrict by default (only annotated boundaries are checked); `--!strict` adds operator/index/call checks and infers unannotated locals. Type errors are compile errors. A host declares its natives' types with `Compiler::declare(name, "(number) -> nil")`, and the `snippet` type (`snippet`, `snippet(number, number) -> number`) marks a function that must be able to leave the VM: a function literal passed where a snippet is expected is checked to capture and reference values only (see `"snippets"`). See `TYPING_PLAN.md`.
- `"snippets"` (off by default) Let a Lua function **escape the VM**: `Snippet::extract(vm, &fn_value)` (from a host native) or `Lua::extract_snippet(src)` captures a function's bytecode plus value-copies of the locals it closed over and the value globals it reads, as plain `Send + Sync` data. Hand it to another thread and `Lua::build_snippet(&s)` there (~5 µs) for an isolated VM you can call repeatedly — `call(&[ExVal])`, or the allocation-free `call_f64(&[f64])` / `render(&mut [f32], …)` for per-sample work like a synth voice. Reference captures (functions, userdata) are rejected at extraction; reference *globals* (`math`, user functions) resolve from the snippet's own VM, and every error is tagged `[snippet]` with a hint naming any such global that came back nil. With `"typing"` the same rules are checked at **compile time**: declare the consuming native as taking a `snippet(...)` and a literal that captures a function or references a script global is a type error naming it, in the editor too. See `SPEC-snippets.md`.
- `"vector"` (off by default) Immutable f32 vector and quaternion **value types** backed by glam (`silt_lua::glam` is re-exported; `glam::Vec2/Vec3/Vec4/Quat` convert to and from script values, so userdata fields can be typed with them).
  - Vectors: `vec2(x, y)`, `vec3(x, y, z)`, `vec4(x, y, z, w)`; read-only fields `.x .y .z .w`; `+ - * /` component-wise or with a scalar on either side, unary `-`, `==` by value; `type(v)` is `"vec2"`/`"vec3"`/`"vec4"`.
  - Vector methods (`v:name(...)`, also reachable as `vec.name(v, ...)`): `length()`, `length_squared()`, `normalize()`, `dot(o)`, `distance(o)`, `cross(o)` (vec3), `lerp(o, t)`, `min(o)`, `max(o)`, `abs()`, `floor()`, `clamp(lo, hi)` (each bound a vector or a number), `angle(o)` (unsigned angle between, radians), `project(o)` (self projected onto `o`), `reflect(n)` (`n` a unit normal), and `with_x(n)` / `with_y(n)` / `with_z(n)` / `with_w(n)`, which return a copy with one component replaced (there is no in-place `v.x = n`).
  - Quaternions: `quat(x, y, z, w)` (raw components; `quat()` is the identity), `quat.axis(axis, angle)`, `quat.euler(x, y, z)`, `quat.between(a, b)` (shortest arc from direction `a` to `b`), `quat.look(dir, up)`. Angles are radians and rotations right-handed. `quat.euler` is XYZ order, i.e. `quat.axis(X, x) * quat.axis(Y, y) * quat.axis(Z, z)`. `quat.look` returns the rotation that maps local **+Z onto `dir`** with local +Y as close to `up` as possible (local +X is `up × dir`; `up` defaults to `vec3(0, 1, 0)`). `q * r` is the Hamilton product (applies `r` first, then `q`), `q * v` rotates a vec3, `-q` negates, `==` compares components; any other arithmetic on a quat is a runtime error. `type(q)` is `"quat"`, fields `.x .y .z .w` are read-only.
  - Quaternion methods (same `vec` table): `inverse()` (conjugate, for unit quats), `normalize()`, `length()`, `dot(o)`, `slerp(o, t)`, `lerp(o, t)` (normalized lerp), `euler()` (three numbers `x, y, z`, XYZ order), `axis()` (vec3), `angle()` (number), `with_x/y/z/w(n)`.
- `"wgsl"` (off by default; implies `vector`) Compile a live Lua function to **WGSL**, so it can run on the GPU: `wgsl::compile(vm, &fn_value, &options)` returns the shader functions as text, plus how to fill their inputs.
  - Follows every Lua function it calls: global, captured, local, in a table, or passed as an argument. Works: numbers, bools, `vec2/3/4`, quats, and the methods of both, `math`, `if`, `and`/`or`, `for i = a, b`, `while`, `repeat`, `break`, `continue`, several return values, destructuring.
  - Numbers, bools, vectors and quats from outside (globals, captured locals, table fields) become inputs. `shader.read(vm, &f)` gives their values each frame without recompiling, or `None` when the shader has to be compiled again.
  - `Options` says what only the host knows: the parameter types, what must be returned, its own functions (`.function("now", &[], Ty::Num, "now")`) and where the inputs are bound. The host writes the rest of the module.
  - Refused, with the line: strings, making or changing tables, `for .. in`, recursion, setting globals, a value that may be nil. Every loop is capped (`max_turns`, 256): a `for` with constant bounds past it is an error, any other loop stops there.
  - Everything is `f32`: integers are exact to 2^24, bitwise operators work on 32 bits, and `0/0` is refused. `normalize()` of a zero vector or quat is zero, not NaN.
  - A quat is a `vec4<f32>` in the shader (`Ty::Quat`). Make one that is the same for every pixel outside the function, so that only `q * v` is left to do there. Names starting with `silt_` or `Silt_` are taken by the compiled code.
- `"hot-swap"` (off by default) Live code hot-swapping for dev/live-reload tooling. `Lua::hotswap(old, new)` diffs the two sources: a root-level change is a full VM reset; a function-body-only change is applied *live* with no re-run and all state preserved. Changed **top-level global** functions are rebound in place, and changed **nested / instance methods** are redirected via a shared prototype cell so every existing instance picks up the new body on its next call while keeping its own captured state (the unchanged enclosing function is left alone). Not needed for normal embedding, so it's gated off.
- `"lsp"` (off by default) Pure-Rust language-analysis API for editor/tooling integration, returning **native Rust types** (no JSON): `diagnostics` (compile errors with full spans, without running the code), `format` (Lua-style re-indentation), and the editor features `hover`, `definition`, `references`, `rename`, `completion`, `document_symbols`, `signature_help`, `semantic_tokens`, all under `silt_lua::lsp`. Call these directly in-process.
- `"lsp-server"` (off by default, implies `lsp` and `typing`) A JSON-RPC-over-stdio language server for editors like Neovim, built on the `lsp` core (adds `serde_json` only for the wire format). See **Editor integration** below.

## Editor integration (LSP)

silt can act as a language server so editors get live diagnostics and formatting for silt/Lua source — including silt's custom syntax (arrow functions, compound assignment, `!`, etc.) that a stock Lua LSP wouldn't understand.

Install the `silt` command and launch the server over stdio:

```sh
cargo install --path cli                       # `silt lsp` is on by default
silt lsp                                       # speaks LSP/JSON-RPC on stdio
```

`silt lsp` writes **only** framed JSON-RPC to stdout (logs go to stderr). It provides **diagnostics** (compile and type errors with full spans, on open/change), **formatting** (honoring `tabSize`/`insertSpaces`), **hover** (signature, declared types and the `--` doc comment above a definition), **go to definition**, **find references**, **rename**, **completion** (symbols in scope, the standard library enumerated from the real globals table, `recv.` members seen in the file or declared by the receiver's table-shape type, a vector's components, type names after `:`), **document symbols** (outline), **signature help** (active parameter tracking; `obj:method(` drops `self`) and **semantic tokens**. Scoping follows Lua: shadowing resolves to the innermost definition, loop variables end with their loop, arrow parameters with the arrow's body.

### Neovim

No plugin required (Neovim 0.8+). Point the built-in client at the `silt` binary:

```lua
-- ~/.config/nvim/after/ftplugin/lua.lua  (or inside a FileType autocmd)
vim.lsp.start({
  name = "silt",
  cmd = { "silt", "lsp" },          -- or an absolute path to the built binary
  root_dir = vim.fs.dirname(vim.fs.find({ ".git" }, { upward = true })[1])
             or vim.fn.getcwd(),
  -- optional: the host's natives, so scripts are type-checked against them
  -- ("declareInSnippet" lists natives the host also provides inside snippet VMs)
  init_options = {
    declare = { instr = "(number, snippet(number, number) -> number) -> nil" },
    declareInSnippet = { emit = "(number) -> nil" },
    -- files or directories whose globals every document can see: sibling scripts
    -- and `---@meta` stubs (`---@param`/`---@return`/`---@type` fold into hovers)
    library = { vim.fn.getcwd() },
  },
})
```

With `library`, hover, completion, signature help and go-to-definition reach definitions in those files (a document's own definitions win). Directories are scanned recursively for `.lua`/`.silt` (skipping hidden dirs, `target`, `node_modules`; at most 500 files), and open buffers update the library live. Built with `vector`, the `vec2/3/4` constructors and `:dot`/`:cross`/… methods are documented too.

Diagnostics then appear automatically via `vim.diagnostic`; format the buffer with `vim.lsp.buf.format()`.

> Note: diagnostics only flag what silt's single-pass compiler detects (unterminated blocks, missing tokens, …); it is permissive about some malformed input. Columns are Unicode-char based — exact for ASCII/BMP source.

## Examples

```rust

let source_in = r#"
do
    local d=5
    function sum()
        local a=1
        local b=2
        local c=3
        return a+b+c+d+8
    end

    return sum()
end
"#;

let mut vm = Lua::new();
vm.load_standard_library();
match vm.run(source_in) {
    Ok(value) => {
        println!(">> {}", value);
        assert_eq!(value, Value:Integer(19));
    }
    Err(e) => {
        e.iter().for_each(|e| println!("!!Err: {}", e));
    }
}
```
