-- A tour of silt's additions to Lua 5.4, in one runnable script.
-- Run it with `silt examples/superset_tour.lua`; every section prints a line.
-- (A `--!strict` first line would add operator, index and call checks and
-- infer unannotated locals; it's left off because strict mode types vector
-- arithmetic as `number` for now.)

-- ── Types ────────────────────────────────────────────────────────────────
-- Aliases (usable before they're defined), table shapes, arrays, maps,
-- unions, singleton strings, optionals and function types.
type Point = {x: number, y: number}
type Facing = "north" | "south" | "east" | "west"
type Inventory = {[string]: number}
type Path = {Point}
type Mapper = (number) -> number
type Enemy = {name: string, hp: number, facing: Facing, boss: boolean?}

-- Annotated globals are checked on every later assignment.
global frame: number = 0
global title: string = "superset tour"

-- Typed parameters and return types.
local function manhattan(a: Point, b: Point): number
    return math.abs(a.x - b.x) + math.abs(a.y - b.y)
end

-- Several results, with a variadic tail of strings.
local function parse(line: string): (number, ...string)
    local words = {}
    for w in string.gmatch(line, "%a+") do
        words[#words + 1] = w
    end
    return #words, table.unpack(words)
end

-- Narrowing: inside `if hp then`, an optional is known to be there.
local function describe(hp: number?): string
    if hp then
        return "hp " .. hp
    end
    return "no hp"
end

-- `type(x) == ...` narrows a union.
local function width(v: number | string): number
    if type(v) == "string" then
        return #v
    else
        return v               -- the remaining member: number
    end
end

print(manhattan({x = 0, y = 0}, {x = 3, y = -4}), describe(nil), width("four"))
local count, first = parse("north wind blows")
print("parsed", count, first)

-- ── Number literals with underscores ─────────────────────────────────────
local budget = 1_000_000
local mask = 0xFF_FF
print("budget", budget, "mask", mask)

-- ── `!` and `!=` ──────────────────────────────────────────────────────────
local done = false
if !done and budget != 0 then
    print("bang: not done, budget isn't zero")
end

-- ── Short declarations ────────────────────────────────────────────────────
speed := 4.5               -- same as `local speed = 4.5`
lo, hi := 1, 10            -- several at once
print("short declare", speed, lo, hi)

-- ── Compound assignment ───────────────────────────────────────────────────
local n = 10
n += 5      -- 15
n -= 3      -- 12
n *= 2      -- 24
n /= 4      -- 6.0
n //= 1     -- 6.0
n %= 4      -- 2.0
n ^= 3      -- 8.0
local log = "n"
log ..= " = " .. n
print(log)

local stats: Inventory = {gold = 0}
stats.gold += 25           -- fields and indexes work too
stats["gold"] *= 2
frame += 1                 -- and annotated globals
print("gold", stats.gold, "frame", frame)

-- ── Arrow functions ──────────────────────────────────────────────────────
local double: Mapper = x -> x * 2                -- one bare parameter
local add = (a: number, b: number) -> a + b      -- parenthesized, typed
local adder = a -> b -> a + b                     -- curried
local clamp = (v, low, high) -> do                -- a block body
    if v < low then return low end
    if v > high then return high end
    v                                             -- always implicitly returned
end

local function map(list: {number}, f: Mapper): {number}
    local out = {}
    for i, v in ipairs(list) do out[i] = f(v) end
    return out
end

local doubled = map({1, 2, 3}, x -> x * 2)       -- a comma ends an arrow body
print("arrows", double(21), add(2, 3), adder(10)(5), clamp(42, 0, 9), doubled[3])
print("inline", ((x) -> x * x)(9))

-- ── Destructuring ────────────────────────────────────────────────────────
-- `{…}` takes fields by name, `[…]` takes positions; `key = name` renames.
local {floor, sqrt} = math
local goblin: Enemy = {name = "Grib", hp = 12, facing = "west"}
local {name, hp = health, facing: Facing} = goblin
local [p1, p2] = {"first", "second"}
print("destructured", name, health, facing, p1, p2, floor(sqrt(17)))

{x, y} := {x = 3, y = 4}    -- with a short declaration
{x, y} = {x = y, y = x}     -- or assign existing variables (a swap)
print("swap", x, y)

local points: Path = {{x = 1, y = 1}, {x = 0, y = 0}, {x = 2, y = 3}}
for i, {x, y} in ipairs(points) do                -- in a `for`
    if x == 0 and y == 0 then continue end         -- `continue` skips to the next pass
    print("point", i, x + y)
end

local function len({x, y}: Point): number          -- as a parameter
    return sqrt(x * x + y * y)
end
local area = ({w, h}) -> w * h                      -- in an arrow
print("len", len({x = 3, y = 4}), "area", area({w = 2, h = 5}))

-- ── Vectors ──────────────────────────────────────────────────────────────
-- Immutable f32 values with arithmetic, fields and methods.
local origin = vec3(0, 0, 0)
local dir = vec3(1, 2, 2):normalize()
local step = dir * 3 + vec3(0, 0, 1)
print("vec", step.x, step.y, step.z, dir:length())

local {x = vx, z = vz} = step                       -- patterns read vector fields
local ux, uy, uz = step:unpack()                    -- or take all components
print("components", vx, vz, ux + uy + uz)

local uv = vec2(0.25, 0.75)
local tint = vec4(1, 0.5, 0.25, 1)
print("vec2/vec4", uv.y - uv.x, tint.w, -uv)

-- Ray helpers return the distance along the ray, or nil on a miss.
local t = origin:ray_sphere(vec3(0, 0, 1), vec3(0, 0, 10), 2)
if t then
    print("ray hit at", t, "point", (origin + vec3(0, 0, 1) * t).z)
end
-- Quaternions: `quat(x, y, z, w)`, or a constructor on the `quat` table.
local turn = quat.axis(vec3(0, 1, 0), math.pi / 2)
local facing = turn * vec3(1, 0, 0)                 -- rotate a vector
print("quat", facing.z, turn:angle(), (quat.look(facing) * vec3(0, 0, 1)):distance(facing) < 1e-5)
local bounce = vec3(1, -1, 0):reflect(vec3(0, 1, 0))
local halfway = origin:lerp(vec3(10, 10, 10), 0.5)
print("reflect", bounce.y, "lerp", halfway.x)

-- ── Snippet functions ────────────────────────────────────────────────────
-- `snippet(...)` marks a function that must be able to leave the VM: a
-- literal passed where one is expected may capture values only.
local function render(voice: snippet(number) -> number, samples: number): number
    local sum = 0
    for i = 1, samples do sum += voice(i) end
    return sum
end
local gain = 0.5                                    -- a plain value: capturable
print("snippet", render(s -> s * gain, 4))

-- ── All together ─────────────────────────────────────────────────────────
type Body = {pos: vec3, vel: vec3, mass: number}

local bodies: {Body} = {
    {pos = vec3(0, 10, 0), vel = vec3(1, 0, 0), mass = 2},
    {pos = vec3(5, 20, 0), vel = vec3(0, 2, 0), mass = 1_000},
}
local gravity = vec3(0, -9.8, 0)
local step_body = (b: Body, dt: number) -> do
    local {pos, vel} = b
    b.vel = vel + gravity * dt
    b.pos = pos + b.vel * dt
    b
end

for _, {pos} in ipairs(bodies) do print("before", pos.y) end
ticks := 0
while ticks != 3 do
    for _, b in ipairs(bodies) do step_body(b, 0.1) end
    ticks += 1
end
print("after", bodies[1].pos.y < 10, #bodies)

-- ── Implicit returns ─────────────────────────────────────────────────────
-- A function's last expression is its result; so is the file's.
local function square(v: number): number
    v * v
end

local function summary(): string
    string.format("%s: frame %d, gold %d", title, frame, stats.gold)
end

print("implicit", square(12), summary())

-- The script's own result: its last expression.
square(budget // 1_000)
