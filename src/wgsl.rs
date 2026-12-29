//! Lua functions as WGSL (feature `wgsl`): [`compile`] turns a live function, and
//! every Lua function it calls, into shader source.
//!
//! ```ignore
//! let opts = Options::new()
//!     .param(Ty::Vec(2))                                  // f(p, pic)
//!     .param_function("pic")
//!     .function("pic", &[Ty::Vec(2)], Ty::Vec(3), "pic")  // `fn pic(..)` is the host's
//!     .function("now", &[], Ty::Num, "now")
//!     .returns(Ty::Vec(3))
//!     .inputs("u.v");
//! let shader = wgsl::compile(vm, &f, &opts)?;
//! // shader.code: WGSL functions, to be put into the host's own module
//! // shader.read(vm, &f): the numbers behind `u.v`, as they are now
//! ```
//!
//! The function is read where it lives, in the VM: the values it captured, the
//! functions it reaches (global, captured, or in a table) and its source lines are
//! all there. Numbers, bools, vectors and quats from outside become *inputs*, elements of
//! one `array<vec4<f32>, N>` the host binds, so changing them needs no new shader.
//!
//! Types are inferred: each function is written once per set of argument types it
//! is called with. Everything is `f32`, integers included. What can't be said in a
//! shader (strings, making tables, recursion, a value that may be nil) is an error
//! with the line it is on, never a guess.
//!
//! A quat is a `vec4<f32>` in the shader, with its own arithmetic ([`Ty::Quat`]). One
//! that is the same for every pixel is best made outside the function: as an input it
//! costs nothing, and `q * v` is then all that is left to do.
//!
//! Names that start with `silt_` or `Silt_` are for the functions and structs this
//! adds: the host's own should start otherwise.
//!
//! # From bytecode to blocks
//!
//! WGSL has no jumps, so blocks are rebuilt from the bytecode's. That is exact, not
//! a guess, because where a jump lands says what it is. A `REWIND` or `FORLOOP`
//! bounds a loop; inside it a `FORWARD` to the loop's end is `break` and one to its
//! last instruction is `continue`; any other `FORWARD` ends a `then` and skips its
//! `else`. An `else` that ends a loop's body lands where `continue` does, and there
//! the two mean the same. `walk` has no `_` arm for instructions: a new one doesn't
//! compile until it says what it is here.

use std::{collections::HashMap, fmt, rc::Rc};

use gc_arena::{lock::RefLock, Gc};

use crate::{
    code::{OpCode, MULTIRET},
    function::{Closure, FunctionObject},
    lua::VM,
    table::Table,
    value::Value,
};

/// A type a shader value can have.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Ty {
    /// Any Lua number, as an `f32`.
    Num,
    Bool,
    /// A vector of 2, 3 or 4 numbers.
    Vec(u8),
    /// A rotation: a `vec4<f32>` in WGSL, but never taken for a vec4.
    Quat,
}

impl Ty {
    /// The type's WGSL name.
    pub fn wgsl(self) -> &'static str {
        match self {
            Ty::Num => "f32",
            Ty::Bool => "bool",
            Ty::Vec(2) => "vec2<f32>",
            Ty::Vec(3) => "vec3<f32>",
            Ty::Vec(_) | Ty::Quat => "vec4<f32>",
        }
    }
    fn lua(self) -> &'static str {
        match self {
            Ty::Num => "a number",
            Ty::Bool => "true or false",
            Ty::Vec(2) => "a vec2",
            Ty::Vec(3) => "a vec3",
            Ty::Vec(_) => "a vec4",
            Ty::Quat => "a quat",
        }
    }
    fn short(self) -> &'static str {
        match self {
            Ty::Num => "f",
            Ty::Bool => "b",
            Ty::Vec(2) => "v2",
            Ty::Vec(3) => "v3",
            Ty::Vec(_) => "v4",
            Ty::Quat => "q",
        }
    }
    /// How many of `.x .y .z .w` it has.
    fn fields(self) -> usize {
        match self {
            Ty::Num | Ty::Bool => 0,
            Ty::Vec(n) => n as usize,
            Ty::Quat => 4,
        }
    }
}

#[derive(Clone, Debug)]
enum Param {
    Value(Ty),
    Function(String),
}

#[derive(Clone, Debug)]
struct HostFn {
    params: Vec<Ty>,
    ret: Ty,
    wgsl: String,
}

/// What silt can't know about the shader a function goes into.
#[derive(Clone, Debug)]
pub struct Options {
    entry: String,
    params: Vec<Param>,
    returns: Option<Ty>,
    functions: HashMap<String, Vec<HostFn>>,
    aliases: HashMap<String, String>,
    inputs: String,
    max_inputs: usize,
    max_turns: u32,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            entry: "lua_main".into(),
            params: vec![],
            returns: None,
            functions: HashMap::new(),
            aliases: HashMap::new(),
            inputs: "inputs".into(),
            max_inputs: 64,
            max_turns: 256,
        }
    }
}

impl Options {
    pub fn new() -> Self {
        Self::default()
    }
    /// The WGSL name of the compiled function (`lua_main`).
    pub fn entry(mut self, name: &str) -> Self {
        self.entry = name.into();
        self
    }
    /// The function's next parameter. The WGSL function takes all of these, also
    /// the ones the Lua function leaves out.
    pub fn param(mut self, ty: Ty) -> Self {
        self.params.push(Param::Value(ty));
        self
    }
    /// The function's next parameter is a function, one of [`Options::function`]'s.
    /// It isn't a parameter in WGSL.
    pub fn param_function(mut self, name: &str) -> Self {
        self.params.push(Param::Function(name.into()));
        self
    }
    /// What the function has to return. For a vector, a number (every component),
    /// one number per component, or a longer vector (cut short) will do as well.
    /// Without this it returns what it returns: see [`Shader::returns`].
    pub fn returns(mut self, ty: Ty) -> Self {
        self.returns = Some(ty);
        self
    }
    /// The Lua function `name` (`now`, `math.random`) is `wgsl(..)` in the shader,
    /// for these argument types. Can be given again with others.
    pub fn function(mut self, name: &str, params: &[Ty], ret: Ty, wgsl: &str) -> Self {
        self.functions.entry(name.into()).or_default().push(HostFn {
            params: params.to_vec(),
            ret,
            wgsl: wgsl.into(),
        });
        self
    }
    /// The global function `name` does what `as_name` does: `alias("flr", "math.floor")`.
    pub fn alias(mut self, name: &str, as_name: &str) -> Self {
        self.aliases.insert(name.into(), as_name.into());
        self
    }
    /// The WGSL expression for the `array<vec4<f32>, N>` that holds the inputs
    /// (`inputs`), and which the host declares.
    pub fn inputs(mut self, expr: &str) -> Self {
        self.inputs = expr.into();
        self
    }
    /// How many inputs there is room for (64).
    pub fn max_inputs(mut self, n: usize) -> Self {
        self.max_inputs = n;
        self
    }
    /// How many turns a loop gets (256), as one without an end hangs the GPU. A
    /// `for` whose constant bounds need more is an error; any other loop stops there.
    pub fn max_turns(mut self, n: u32) -> Self {
        self.max_turns = n;
        self
    }
}

/// Why a function can't be a shader, and where.
#[derive(Clone, Debug, PartialEq)]
pub struct WgslError {
    pub message: String,
    /// The Lua function it is in, when that has a name.
    pub function: Option<String>,
    /// First and last (inclusive) `(line, column)` of the code at fault.
    pub span: ((usize, usize), (usize, usize)),
}

impl WgslError {
    /// The line it is on, or 0 when it is on none.
    pub fn line(&self) -> usize {
        self.span.0 .0
    }
}

impl fmt::Display for WgslError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line() > 0 {
            write!(f, "line {}: ", self.line())?;
        }
        if let Some(n) = &self.function {
            write!(f, "in '{n}': ")?;
        }
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for WgslError {}

impl From<String> for WgslError {
    fn from(message: String) -> Self {
        WgslError { message, function: None, span: ((0, 0), (0, 0)) }
    }
}
impl From<&str> for WgslError {
    fn from(message: &str) -> Self {
        message.to_string().into()
    }
}

type Res<T> = Result<T, WgslError>;

fn fail<T>(message: impl Into<WgslError>) -> Res<T> {
    Err(message.into())
}

/// How to get to a value from the compiled function, to read it again later.
#[derive(Clone, Debug, PartialEq)]
enum Place {
    Entry,
    Global(String),
    Upvalue(Box<Place>, usize),
    Field(Box<Place>, Key),
}

#[derive(Clone, Debug, PartialEq)]
enum Key {
    Name(String),
    Index(i64),
}

impl Place {
    /// The value there now. `Nil` when the way to it is gone.
    fn read<'gc>(&self, vm: &VM<'gc>, entry: &Value<'gc>) -> Value<'gc> {
        match self {
            Place::Entry => *entry,
            Place::Global(n) => vm.globals.borrow().get_str(n).copied().unwrap_or_default(),
            Place::Upvalue(f, i) => match f.read(vm, entry) {
                Value::Closure(c) => upvalue(vm, &c, *i),
                _ => Value::Nil,
            },
            Place::Field(t, k) => match t.read(vm, entry) {
                Value::Table(t) => {
                    let t = t.borrow();
                    match k {
                        Key::Name(n) => t.get_str(n).copied(),
                        Key::Index(i) => t.get(Value::Integer(*i)).copied(),
                    }
                    .unwrap_or_default()
                }
                _ => Value::Nil,
            },
        }
    }
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Place::Entry => write!(f, "the function"),
            Place::Global(n) => write!(f, "'{n}'"),
            Place::Upvalue(..) => write!(f, "a local from outside the function"),
            Place::Field(_, Key::Name(n)) => write!(f, "'.{n}'"),
            Place::Field(_, Key::Index(i)) => write!(f, "'[{i}]'"),
        }
    }
}

fn upvalue<'gc>(vm: &VM<'gc>, c: &Closure<'gc>, i: usize) -> Value<'gc> {
    c.upvalues.get(i).map(|u| u.borrow().copy_value(vm.stack_slice())).unwrap_or_default()
}

/// A function's code, by address: a different one means the shader is out of date.
fn code_of(v: &Value) -> Option<usize> {
    match v {
        Value::Closure(c) => Some(Gc::as_ptr(c.function) as usize),
        Value::Function(f) => Some(Gc::as_ptr(*f) as usize),
        _ => None,
    }
}

/// The Rust function that calling this table runs, by address.
fn calls<'gc>(t: &Gc<'gc, RefLock<Table<'gc>>>) -> Option<usize> {
    let Value::Table(meta) = t.borrow().get_metatable() else { return None };
    let f = meta.borrow().get_str("__call").copied();
    match f {
        Some(Value::NativeFunction(f)) => Some(Gc::as_ptr(f) as usize),
        _ => None,
    }
}

fn input_of(v: &Value) -> Option<(Ty, [f32; 4])> {
    Some(match v {
        Value::Integer(i) => (Ty::Num, [*i as f32, 0., 0., 0.]),
        Value::Number(n) => (Ty::Num, [*n as f32, 0., 0., 0.]),
        Value::Bool(b) => (Ty::Bool, [*b as u8 as f32, 0., 0., 0.]),
        Value::Vec2(v) => (Ty::Vec(2), [v.0.x, v.0.y, 0., 0.]),
        Value::Vec3(v) => (Ty::Vec(3), [v.0.x, v.0.y, v.0.z, 0.]),
        Value::Vec4(v) => (Ty::Vec(4), v.0.to_array()),
        Value::Quat(q) => (Ty::Quat, q.0.to_array()),
        _ => return None,
    })
}

/// A compiled function.
#[derive(Clone, Debug, PartialEq)]
pub struct Shader {
    /// WGSL functions (and the structs they return), the entry last. The host adds
    /// the rest of the module: the inputs' binding, its own functions, the stages.
    pub code: String,
    /// The compiled function's WGSL name.
    pub entry: String,
    /// What it returns. One is returned as it is; several as a struct whose fields
    /// are `r0`, `r1`...
    pub returns: Vec<Ty>,
    inputs: Vec<(Place, Ty)>,
    /// The Lua functions that were compiled in.
    code_at: Vec<(Place, usize)>,
}

impl Shader {
    /// The type of each input, in the order of [`Shader::read`].
    pub fn input_types(&self) -> impl ExactSizeIterator<Item = Ty> + '_ {
        self.inputs.iter().map(|i| i.1)
    }

    /// What the inputs are now, for `f`, the function that was compiled: one element
    /// of the array each. Cheap enough for every frame. `None` when the shader no
    /// longer fits: an input has another type, or a function it calls was replaced.
    /// Then it takes a new [`compile`].
    pub fn read<'gc>(&self, vm: &VM<'gc>, f: &Value<'gc>) -> Option<Vec<[f32; 4]>> {
        if self.code_at.iter().any(|(p, code)| code_of(&p.read(vm, f)) != Some(*code)) {
            return None;
        }
        self.inputs
            .iter()
            .map(|(p, ty)| input_of(&p.read(vm, f)).filter(|i| i.0 == *ty).map(|i| i.1))
            .collect()
    }
}

/// Compile the Lua function `f` and all it calls.
pub fn compile<'gc>(vm: &VM<'gc>, f: &Value<'gc>, opts: &Options) -> Result<Shader, WgslError> {
    let mut c = Compiler {
        vm,
        opts,
        natives: HashMap::new(),
        libs: vec![],
        inputs: vec![],
        code_at: vec![],
        fns: String::new(),
        structs: vec![],
        made: HashMap::new(),
        helpers: vec![],
        n: 0,
        calls: 0,
    };
    c.name_natives();
    let V::Fn(callee) = c.value(*f, Place::Entry)? else {
        return fail("it is not a function");
    };
    let Callee::Lua(func) = &*callee else {
        return fail("it is not a Lua function");
    };
    if func.code.arity as usize > opts.params.len() {
        return fail(format!(
            "it takes {} arguments, but there are only {}",
            func.code.arity,
            opts.params.len()
        ));
    }
    let (mut args, mut params) = (vec![], vec![]);
    for (i, p) in opts.params.iter().enumerate() {
        args.push(match p {
            Param::Function(n) => V::Fn(Rc::new(Callee::Native(n.clone()))),
            Param::Value(t) => {
                let n = format!("p{i}_");
                params.push(format!("{n}: {}", t.wgsl()));
                V::X(n, *t)
            }
        });
    }
    let returns = c.body(func, args, params, &opts.entry, true)?;
    let mut code = c.structs.iter().map(|s| struct_of(s)).collect::<String>();
    code.extend(c.helpers.iter().copied());
    code.push_str(&c.fns);
    Ok(Shader { code, entry: opts.entry.clone(), returns, inputs: c.inputs, code_at: c.code_at })
}

const POW: &str = "fn silt_pow(a: f32, b: f32) -> f32 {
	if (b == 0.0) { return 1.0; }
	let odd = abs(b) % 2.0 == 1.0;
	return pow(abs(a), b) * select(1.0, -1.0, a < 0.0 && odd);
}
";

// Quats, as glam (which the VM uses) works them out, special cases included. None is
// taken to be of unit length unless glam does so too.

const QMUL: &str = "fn silt_qmul(a: vec4<f32>, b: vec4<f32>) -> vec4<f32> {
	return vec4<f32>(a.w * b.xyz + b.w * a.xyz + cross(a.xyz, b.xyz), a.w * b.w - dot(a.xyz, b.xyz));
}
";
const QROT: &str = "fn silt_qrot(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
	let b = q.xyz;
	return v * (q.w * q.w - dot(b, b)) + b * (dot(v, b) * 2.0) + cross(b, v) * (q.w * 2.0);
}
";
/// Unit length, or zero for what has no direction.
const UNIT: &str = "fn silt_unit(v: vec3<f32>) -> vec3<f32> {
	let l = length(v);
	if (l >= 1.2e-38 && l <= 3.4e38) { return v / l; }
	return vec3<f32>(0.0, 0.0, 0.0);
}
";
/// A unit vector across a unit vector. The sign is that of a -0 as well.
const ACROSS: &str = "fn silt_across(v: vec3<f32>) -> vec3<f32> {
	let s = select(1.0, -1.0, (bitcast<u32>(v.z) >> 31u) == 1u);
	let a = -1.0 / (s + v.z);
	return vec3<f32>(v.x * v.y * a, s + v.y * v.y * a, -v.y);
}
";
const QAXIS: &str = "fn silt_qaxis(axis: vec3<f32>, angle: f32) -> vec4<f32> {
	let a = silt_unit(axis);
	if (all(a == vec3<f32>(0.0, 0.0, 0.0))) { return vec4<f32>(0.0, 0.0, 0.0, 1.0); }
	return vec4<f32>(a * sin(angle * 0.5), cos(angle * 0.5));
}
";
const QEULER: &str = "fn silt_qeuler(x: f32, y: f32, z: f32) -> vec4<f32> {
	let s = sin(vec3<f32>(x, y, z) * 0.5);
	let c = cos(vec3<f32>(x, y, z) * 0.5);
	return vec4<f32>(
		c.y * s.x * c.z + s.y * c.x * s.z,
		s.y * c.x * c.z - c.y * s.x * s.z,
		c.y * c.x * s.z + s.y * s.x * c.z,
		c.y * c.x * c.z - s.y * s.x * s.z);
}
";
/// The last case is a half turn, w as a cosine in f32 leaves it.
const QBETWEEN: &str = "fn silt_qbetween(from_: vec3<f32>, to_: vec3<f32>) -> vec4<f32> {
	let a = silt_unit(from_);
	let b = silt_unit(to_);
	let zero = vec3<f32>(0.0, 0.0, 0.0);
	let d = dot(a, b);
	if (all(a == zero) || all(b == zero) || d > 0.99999976) { return vec4<f32>(0.0, 0.0, 0.0, 1.0); }
	if (d < -0.99999976) { return vec4<f32>(silt_across(a), -4.371139e-8); }
	let q = vec4<f32>(cross(a, b), 1.0 + d);
	return q / length(q);
}
";
const QLOOK: &str = "fn silt_qlook(dir: vec3<f32>, up: vec3<f32>) -> vec4<f32> {
	let zero = vec3<f32>(0.0, 0.0, 0.0);
	let f = silt_unit(dir);
	if (all(f == zero)) { return vec4<f32>(0.0, 0.0, 0.0, 1.0); }
	var r = silt_unit(cross(up, f));
	if (all(r == zero)) { r = silt_across(f); }
	let u = cross(f, r);
	if (f.z <= 0.0) {
		let d = u.y - r.x;
		if (d <= 0.0) {
			let n = 1.0 - f.z - d;
			return vec4<f32>(n, r.y + u.x, r.z + f.x, u.z - f.y) * (0.5 / sqrt(n));
		}
		let n = 1.0 - f.z + d;
		return vec4<f32>(r.y + u.x, n, u.z + f.y, f.x - r.z) * (0.5 / sqrt(n));
	}
	let s = u.y + r.x;
	if (s <= 0.0) {
		let n = 1.0 + f.z - s;
		return vec4<f32>(r.z + f.x, u.z + f.y, n, r.y - u.x) * (0.5 / sqrt(n));
	}
	let n = 1.0 + f.z + s;
	return vec4<f32>(u.z - f.y, f.x - r.z, r.y - u.x, n) * (0.5 / sqrt(n));
}
";
const QLERP: &str = "fn silt_qlerp(a: vec4<f32>, b: vec4<f32>, t: f32) -> vec4<f32> {
	let q = a * (1.0 - t) + select(b, -b, dot(a, b) < 0.0) * t;
	return q / max(length(q), 1e-20);
}
";
/// The polynomial is glam's arc cosine: WGSL's own may be off by more than the small
/// angles here are wide.
const QSLERP: &str = "fn silt_qslerp(a: vec4<f32>, b: vec4<f32>, t: f32) -> vec4<f32> {
	let d = dot(a, b);
	let x = abs(d);
	if (x > 0.9999999) { return silt_qlerp(a, b, t); }
	let angle = sqrt(1.0 - x) * (((((((-0.0012624911 * x + 0.00667009) * x - 0.017088126) * x
		+ 0.03089188) * x - 0.050174303) * x + 0.08897899) * x - 0.2145988) * x + 1.5707963);
	return (a * sin(angle * (1.0 - t)) + select(b, -b, d < 0.0) * sin(angle * t)) / sin(angle);
}
";
const QANGLES: &str = "fn silt_qangles(q: vec4<f32>) -> vec3<f32> {
	let d = q.xyz + q.xyz;
	let sq = q.xyz * d;
	let w = q.w * d;
	let xy = q.x * d.y;
	let xz = q.x * d.z;
	let yz = q.y * d.z;
	let r = vec2<f32>(1.0 - (sq.y + sq.z), xy - w.z);
	let cy = length(r);
	let y = -atan2(-(xz + w.y), cy);
	// looking straight up or down, x and z turn about the same axis
	if (cy > 1.9073486e-6) {
		return vec3<f32>(-atan2(yz - w.x, 1.0 - (sq.x + sq.y)), y, -atan2(r.y, r.x));
	}
	return vec3<f32>(-atan2(-(yz + w.x), 1.0 - (sq.x + sq.z)), y, 0.0);
}
";
const QTURN: &str = "fn silt_qturn(q: vec4<f32>) -> vec4<f32> {
	let l = length(q.xyz);
	if (l >= 1e-8) { return vec4<f32>(q.xyz / l, 2.0 * atan2(l, q.w)); }
	return vec4<f32>(1.0, 0.0, 0.0, 0.0);
}
";

fn struct_name(tys: &[Ty]) -> String {
    let parts: Vec<_> = tys.iter().map(|t| t.short()).collect();
    format!("Silt_{}", parts.join("_"))
}

fn struct_of(tys: &[Ty]) -> String {
    let fields: Vec<_> =
        tys.iter().enumerate().map(|(i, t)| format!("r{i}: {}", t.wgsl())).collect();
    format!("struct {} {{ {} }}\n", struct_name(tys), fields.join(", "))
}

/// The type a function returning these has.
fn returned(tys: &[Ty]) -> String {
    match tys {
        [t] => t.wgsl().into(),
        _ => struct_name(tys),
    }
}

/// What stands for a Lua value while its bytecode is walked.
#[derive(Clone)]
enum V<'gc> {
    /// Nil, with the name of what was nil, if it has one.
    Nil(Option<String>),
    /// A WGSL expression, always a name or a bool literal: every step gets a `let`.
    X(String, Ty),
    Lit(f64),
    /// `c and x`: `x` if the condition holds, else something false. Only `or`, or a
    /// condition, can take it further.
    When(String, String, Ty),
    Str(String),
    Table(Value<'gc>, Place),
    Fn(Rc<Callee<'gc>>),
    /// `obj:name`, waiting for its call.
    Method(String),
    /// A local function's own name inside itself.
    Itself,
    /// Something a shader can't hold, and what it is.
    Other(&'static str),
}

enum Callee<'gc> {
    /// A Rust function of the standard library or the host, by its Lua name.
    Native(String),
    Lua(Func<'gc>),
}

struct Func<'gc> {
    code: &'gc FunctionObject<'gc>,
    ups: Ups<'gc>,
}

#[derive(Clone)]
enum Ups<'gc> {
    /// A function that exists in the VM.
    Live(Place, Option<Gc<'gc, Closure<'gc>>>),
    /// One made by the function being compiled, and the values it captured.
    Made(Vec<V<'gc>>),
}

/// A place on the Lua stack.
#[derive(Clone)]
struct Slot<'gc> {
    v: V<'gc>,
    /// Which of the function's `var`s holds it, once a branch or a loop assigns to
    /// it. `v` no longer counts then.
    var: Option<usize>,
    /// For a `var`: has it been given a value on every way to here? If not, it may
    /// still be nil.
    set: bool,
    /// A function made in here holds its value.
    captured: bool,
}

impl<'gc> Slot<'gc> {
    fn new(v: V<'gc>) -> Self {
        Slot { v, var: None, set: true, captured: false }
    }
}

type Stack<'gc> = Vec<Slot<'gc>>;

struct Var {
    name: String,
    /// None until something is assigned to it.
    ty: Option<Ty>,
}

/// One function being walked.
struct Walk<'gc> {
    code: &'gc FunctionObject<'gc>,
    ups: Ups<'gc>,
    entry: bool,
    vars: Vec<Var>,
    returns: Option<Vec<Ty>>,
    /// Where each `while` and `repeat` starts, and the REWINDs that go back there.
    heads: HashMap<usize, Vec<usize>>,
    /// Where the values of a call that gave all it had start on the stack.
    open: Option<usize>,
    /// The instruction being looked at, for errors.
    at: usize,
}

/// The innermost loop.
struct Loop<'gc> {
    /// Where `continue` and `break` go.
    next: Option<usize>,
    exit: usize,
    /// The jump that leaves a `while` or a `repeat` by its condition.
    test: Option<usize>,
    /// A `repeat` with a `continue`: the prefix of the names that carry its body's
    /// locals to its condition, and how many slots there were outside it.
    carry: Option<(String, usize)>,
    exits: Vec<Stack<'gc>>,
    nexts: Vec<Stack<'gc>>,
}

struct Compiler<'a, 'gc> {
    vm: &'a VM<'gc>,
    opts: &'a Options,
    /// Rust functions' Lua names, by address.
    natives: HashMap<usize, String>,
    /// The standard library's own tables, by address.
    libs: Vec<usize>,
    inputs: Vec<(Place, Ty)>,
    code_at: Vec<(Place, usize)>,
    /// Finished functions.
    fns: String,
    structs: Vec<Vec<Ty>>,
    /// What each function returns, by its code and the types it was called with.
    /// None while it is being written.
    made: HashMap<String, Option<(String, Vec<Ty>)>>,
    helpers: Vec<&'static str>,
    n: usize,
    /// Calls and loops written so far: a right-hand side of `and`/`or` that has any
    /// is worth a branch.
    calls: usize,
}

fn num(n: f64) -> Res<String> {
    // `math.huge`, or anything past an f32, is as far as an f32 goes
    let f = (n as f32).clamp(f32::MIN, f32::MAX);
    if f.is_nan() {
        return fail("a number that is not a number (0/0) can't be used in a shader");
    }
    Ok(if f.is_sign_negative() { format!("({f:?}f)") } else { format!("{f:?}f") })
}

/// `math` functions that are one WGSL function of one argument.
fn plain(name: &str) -> Option<(&'static str, fn(f64) -> f64)> {
    Some(match name {
        "sin" => ("sin", f64::sin),
        "cos" => ("cos", f64::cos),
        "tan" => ("tan", f64::tan),
        "asin" => ("asin", f64::asin),
        "acos" => ("acos", f64::acos),
        "sqrt" => ("sqrt", f64::sqrt),
        "exp" => ("exp", f64::exp),
        "abs" => ("abs", f64::abs),
        "floor" => ("floor", f64::floor),
        "ceil" => ("ceil", f64::ceil),
        _ => return None,
    })
}

const TRUE: &str = "true";
const FALSE: &str = "false";

fn boolean<'gc>(b: bool) -> V<'gc> {
    V::X(b.to_string(), Ty::Bool)
}

/// Where the jump at `i` lands.
fn target(code: &[OpCode], i: usize) -> Option<usize> {
    Some(match &code[i] {
        OpCode::FORWARD(n)
        | OpCode::GOTO_IF_FALSE(n)
        | OpCode::GOTO_IF_TRUE(n)
        | OpCode::POP_AND_GOTO_IF_FALSE(n)
        | OpCode::FOR_NUMERIC(n) => i + 1 + *n as usize,
        OpCode::FOR_GENERIC { exit, .. } => i + 1 + *exit as usize,
        OpCode::REWIND(n) | OpCode::FORLOOP(n, _) => (i + 1).checked_sub(*n as usize)?,
        _ => return None,
    })
}

/// After a branch or a loop: a `var` has a value if it got one on every way here.
fn merge<'gc>(stack: &mut Stack<'gc>, ways: &[Stack<'gc>]) {
    for (i, s) in stack.iter_mut().enumerate() {
        if s.var.is_some() {
            s.set = ways.iter().all(|w| w.get(i).map_or(s.set, |w| w.set));
        }
        s.captured |= ways.iter().any(|w| w.get(i).is_some_and(|w| w.captured));
    }
}

const NONSENSE: &str = "its bytecode makes no sense here";
const GOTO: &str = "'goto' can't be used in a shader";
const NO_RETURN: &str = "it has a way through that returns nothing";

impl<'a, 'gc> Compiler<'a, 'gc> {
    /// Learn what the Rust functions a script can reach are called.
    fn name_natives(&mut self) {
        let globals = self.vm.globals.borrow();
        for lib in ["math", "vec", "quat"] {
            let Some(Value::Table(t)) = globals.get_str(lib) else { continue };
            self.libs.push(Gc::as_ptr(*t) as usize);
            for (k, v) in t.borrow().iter() {
                if let (Value::String(k), Value::NativeFunction(f)) = (k, v) {
                    self.natives.insert(Gc::as_ptr(*f) as usize, format!("{lib}.{}", k.as_str()));
                }
            }
            // `quat(x, y, z, w)`
            if let Some(f) = calls(t) {
                self.natives.insert(f, lib.into());
            }
        }
        for (k, v) in globals.iter() {
            if let (Value::String(k), Value::NativeFunction(f)) = (k, v) {
                let (at, name) = (Gc::as_ptr(*f) as usize, k.as_str());
                // a script's own name for one doesn't hide the one that's known
                let known = self.opts.functions.contains_key(name)
                    || self.opts.aliases.contains_key(name)
                    || name.starts_with("vec");
                if known || !self.natives.contains_key(&at) {
                    self.natives.insert(at, name.into());
                }
            }
        }
    }

    fn id(&mut self, c: &str) -> String {
        self.n += 1;
        format!("{c}{}_", self.n)
    }

    /// Give an expression a name.
    fn set(&mut self, out: &mut String, e: String, t: Ty) -> V<'gc> {
        let n = self.id("t");
        out.push_str(&format!("let {n} = {e};\n"));
        V::X(n, t)
    }

    /// A value of the VM's, and how to find it again.
    fn value(&mut self, v: Value<'gc>, place: Place) -> Res<V<'gc>> {
        Ok(match v {
            Value::Nil => V::Nil(Some(place.to_string())),
            Value::Infinity(neg) => V::Lit(if neg { f64::NEG_INFINITY } else { f64::INFINITY }),
            Value::String(s) => V::Str(s.to_string()),
            Value::Table(_) => V::Table(v, place),
            Value::Closure(c) => {
                let code = Gc::as_ref(c.function);
                self.uses_code(&v, &place);
                V::Fn(Rc::new(Callee::Lua(Func { code, ups: Ups::Live(place, Some(c)) })))
            }
            Value::Function(f) => {
                self.uses_code(&v, &place);
                let ups = Ups::Live(place, None);
                V::Fn(Rc::new(Callee::Lua(Func { code: Gc::as_ref(f), ups })))
            }
            Value::NativeFunction(f) => {
                let name = self.natives.get(&(Gc::as_ptr(f) as usize)).cloned();
                V::Fn(Rc::new(Callee::Native(name.unwrap_or_else(|| "a host function".into()))))
            }
            Value::UserData(_) => V::Other("userdata"),
            Value::Integer(_)
            | Value::Number(_)
            | Value::Bool(_)
            | Value::Vec2(_)
            | Value::Vec3(_)
            | Value::Vec4(_)
            | Value::Quat(_) => {
                let (ty, _) = input_of(&v).ok_or(NONSENSE)?;
                let i = match self.inputs.iter().position(|i| i.0 == place) {
                    Some(i) => i,
                    None if self.inputs.len() == self.opts.max_inputs => {
                        return fail(format!(
                            "it uses more than {} values from outside",
                            self.opts.max_inputs
                        ));
                    }
                    None => {
                        self.inputs.push((place, ty));
                        self.inputs.len() - 1
                    }
                };
                let at = format!("{}[{i}]", self.opts.inputs);
                V::X(
                    match ty {
                        Ty::Num => format!("{at}.x"),
                        Ty::Bool => format!("({at}.x > 0.0)"),
                        Ty::Vec(2) => format!("{at}.xy"),
                        Ty::Vec(3) => format!("{at}.xyz"),
                        Ty::Vec(_) | Ty::Quat => at,
                    },
                    ty,
                )
            }
        })
    }

    fn uses_code(&mut self, v: &Value<'gc>, place: &Place) {
        if let Some(code) = code_of(v) {
            if !self.code_at.iter().any(|c| c.0 == *place) {
                self.code_at.push((place.clone(), code));
            }
        }
    }

    /// `t.name`, `t[1]`
    fn field(&mut self, v: V<'gc>, key: Key, out: &mut String) -> Res<V<'gc>> {
        match v {
            V::Table(t, place) => {
                let Value::Table(table) = t else { return fail(NONSENSE) };
                let found = match &key {
                    Key::Name(n) => table.borrow().get_str(n).copied(),
                    Key::Index(i) => table.borrow().get(Value::Integer(*i)).copied(),
                }
                .unwrap_or_default();
                // `math.pi` won't change
                if self.libs.contains(&(Gc::as_ptr(table) as usize)) {
                    match found {
                        Value::Number(n) => return Ok(V::Lit(n)),
                        Value::Integer(n) => return Ok(V::Lit(n as f64)),
                        _ => {}
                    }
                }
                self.value(found, Place::Field(Box::new(place), key))
            }
            V::Lit(_) | V::X(..) | V::When(..) | V::Nil(_) => {
                let (e, t) = self.x(&v)?;
                let Key::Name(key) = key else {
                    return fail(format!("{} has no numbered fields", t.lua()));
                };
                if t.fields() == 0 {
                    return fail(format!("'.{key}' of {}", t.lua()));
                }
                match "xyzw".find(&key) {
                    Some(i) if key.len() == 1 && i < t.fields() => {
                        Ok(self.set(out, format!("{e}.{key}"), Ty::Num))
                    }
                    _ => fail(format!("'{key}' is not a field of {}", &t.lua()[2..])),
                }
            }
            _ => fail(self.x(&v).err().unwrap_or_else(|| NONSENSE.into())),
        }
    }

    /// A value as an expression.
    fn x(&self, v: &V<'gc>) -> Res<(String, Ty)> {
        Ok(match v {
            V::X(e, t) => (e.clone(), *t),
            V::Lit(n) => (num(*n)?, Ty::Num),
            V::Nil(None) => return fail("nil is used as a value"),
            V::Nil(Some(n)) => return fail(format!("{n} is nil")),
            V::When(..) => return fail("'c and x' may be false: it needs an 'or y' after it"),
            V::Str(_) => return fail("strings can't be used in a shader"),
            V::Table(..) => {
                return fail("tables can't be used in a shader, only the numbers and functions in them")
            }
            V::Fn(c) => {
                return fail(match &**c {
                    Callee::Native(n) => format!("the function '{n}' is used as a value"),
                    Callee::Lua(_) => "a function is used as a value".into(),
                })
            }
            V::Method(n) => return fail(format!("the method '{n}' is used as a value")),
            V::Itself => return fail("it calls itself, which a shader can't do"),
            V::Other(what) => return fail(format!("{what} can't be used in a shader")),
        })
    }

    fn number(&self, v: &V<'gc>, what: &str) -> Res<String> {
        match self.x(v)? {
            (e, Ty::Num) => Ok(e),
            (_, t) => fail(format!("{what} wants a number, not {}", t.lua())),
        }
    }

    /// Lua's idea of true, as a WGSL bool: anything but false and nil.
    fn truth(&self, v: &V<'gc>) -> String {
        match v {
            V::X(e, Ty::Bool) => e.clone(),
            V::When(c, ..) => c.clone(),
            V::Nil(_) => FALSE.into(),
            _ => TRUE.into(),
        }
    }

    /// Write `func` for these arguments, which are named by `params`, as the WGSL
    /// function `id`.
    fn body(
        &mut self,
        func: &Func<'gc>,
        args: Vec<V<'gc>>,
        params: Vec<String>,
        id: &str,
        entry: bool,
    ) -> Res<Vec<Ty>> {
        let code = &func.code.chunk.code;
        let mut heads: HashMap<usize, Vec<usize>> = HashMap::new();
        for (i, op) in code.iter().enumerate() {
            if let (OpCode::REWIND(_), Some(to)) = (op, target(code, i)) {
                if !matches!(code[to], OpCode::FOR_GENERIC { .. }) {
                    heads.entry(to).or_default().push(i);
                }
            }
        }
        let mut w = Walk {
            code: func.code,
            ups: func.ups.clone(),
            entry,
            vars: vec![],
            returns: None,
            heads,
            open: None,
            at: 0,
        };
        // the function, its arguments, and the one value it starts by dropping
        let mut stack = vec![Slot::new(V::Nil(None))];
        let mut args = args.into_iter();
        for _ in 0..func.code.arity {
            stack.push(Slot::new(args.next().unwrap_or(V::Nil(None))));
        }
        stack.push(Slot::new(V::Nil(None)));

        let mut out = String::new();
        let r = if func.code.is_variadic {
            fail("it takes '...', which a shader can't use")
        } else {
            self.walk(&mut w, 0, code.len(), &mut stack, &mut out, None)
                .and_then(|ended| if ended { Ok(()) } else { fail(NO_RETURN) })
        };
        r.map_err(|mut e: WgslError| {
            // the innermost function says where
            if e.line() == 0 {
                e.span = func.code.chunk.get_span(w.at);
                e.function = func.code.name.clone();
            }
            e
        })?;
        let returns = w.returns.ok_or(NO_RETURN)?;
        let ret = returned(&returns);
        self.fns.push_str(&format!("fn {id}({}) -> {ret} {{\n", params.join(", ")));
        for line in out.lines() {
            // a local that had no value at first, whose type is known by now
            if let Some(v) = line.strip_prefix('#').and_then(|n| n.parse::<usize>().ok()) {
                if let Var { name, ty: Some(ty) } = &w.vars[v] {
                    self.fns.push_str(&format!("var {name}: {};\n", ty.wgsl()));
                }
            } else {
                self.fns.push_str(line);
                self.fns.push('\n');
            }
        }
        // every way through has returned, but WGSL can't always see that
        if !out.lines().last().unwrap_or("").starts_with("return") {
            self.fns.push_str(&format!("return {ret}();\n"));
        }
        self.fns.push_str("}\n");
        Ok(returns)
    }

    /// The locals this stretch of code assigns to become `var`s, so that every way
    /// out of it sees the change.
    fn hoist(
        &mut self,
        w: &mut Walk<'gc>,
        code: &[OpCode],
        stack: &mut Stack<'gc>,
        out: &mut String,
    ) -> Res<()> {
        for op in code {
            let (OpCode::SET_LOCAL { index } | OpCode::INCREMENT { index }) = op else { continue };
            let Some(s) = stack.get_mut(*index as usize).filter(|s| s.var.is_none()) else {
                continue;
            };
            let k = w.vars.len();
            let name = self.id("v");
            let ty = match &s.v {
                V::Nil(_) => {
                    out.push_str(&format!("#{k}\n"));
                    s.set = false;
                    None
                }
                V::Fn(_) | V::Table(..) => {
                    return fail("a local that holds a function or a table can't be changed in an 'if' or a loop")
                }
                v => {
                    let (e, t) = self.x(v)?;
                    out.push_str(&format!("var {name}: {} = {e};\n", t.wgsl()));
                    Some(t)
                }
            };
            s.var = Some(k);
            w.vars.push(Var { name, ty });
        }
        Ok(())
    }

    /// A local's value as it is now, whatever becomes of the local.
    fn local(&mut self, w: &Walk<'gc>, s: &Slot<'gc>, out: &mut String) -> Res<V<'gc>> {
        let Some(k) = s.var else { return Ok(s.v.clone()) };
        match &w.vars[k] {
            Var { name, ty: Some(ty) } if s.set => Ok(self.set(out, name.clone(), *ty)),
            _ => fail("a local may still be nil here: not every way to this line gives it a value"),
        }
    }

    fn set_local(
        &mut self,
        w: &mut Walk<'gc>,
        index: u8,
        v: V<'gc>,
        stack: &mut Stack<'gc>,
        out: &mut String,
    ) -> Res<()> {
        let s = stack.get_mut(index as usize).ok_or(NONSENSE)?;
        if s.captured {
            return fail("it changes a local after making a function that uses it");
        }
        let Some(k) = s.var else {
            s.v = v;
            return Ok(());
        };
        if let V::Nil(_) = v {
            s.set = false;
            return Ok(());
        }
        let (e, t) = self.x(&v)?;
        let var = &mut w.vars[k];
        if let Some(was) = var.ty.filter(|was| *was != t) {
            return fail(format!("a local is {} in one place and {} in another", was.lua(), t.lua()));
        }
        var.ty = Some(t);
        s.set = true;
        out.push_str(&format!("{} = {e};\n", var.name));
        Ok(())
    }

    fn up(&mut self, w: &Walk<'gc>, i: usize) -> Res<V<'gc>> {
        match &w.ups {
            Ups::Made(vs) => Ok(vs.get(i).ok_or(NONSENSE)?.clone()),
            Ups::Live(place, Some(c)) => {
                let v = upvalue(self.vm, c, i);
                self.value(v, Place::Upvalue(Box::new(place.clone()), i))
            }
            Ups::Live(_, None) => fail(NONSENSE),
        }
    }

    fn constant(&self, w: &Walk<'gc>, i: u16) -> Res<V<'gc>> {
        Ok(match w.code.chunk.get_constant(i) {
            Value::Integer(n) => V::Lit(*n as f64),
            Value::Number(n) => V::Lit(*n),
            Value::Bool(b) => boolean(*b),
            Value::String(s) => V::Str(s.to_string()),
            _ => return fail("it has a constant a shader can't use"),
        })
    }

    fn name(&self, w: &Walk<'gc>, i: u16) -> Res<String> {
        match self.constant(w, i)? {
            V::Str(s) => Ok(s),
            _ => fail(NONSENSE),
        }
    }

    /// Walk `code[ip..end]`. True when it can't be left at the bottom: every way
    /// through returned, or left the loop or its turn.
    fn walk(
        &mut self,
        w: &mut Walk<'gc>,
        mut ip: usize,
        end: usize,
        stack: &mut Stack<'gc>,
        out: &mut String,
        mut lp: Option<&mut Loop<'gc>>,
    ) -> Res<bool> {
        let code: &'gc [OpCode] = &w.code.chunk.code;
        macro_rules! push {
            ($v:expr) => {{
                let v = $v;
                stack.push(Slot::new(v))
            }};
        }
        macro_rules! pop {
            () => {
                stack.pop().ok_or(NONSENSE)?.v
            };
        }
        while ip < end {
            // a `while` or a `repeat` starts here, the outermost first
            if let Some(back) =
                w.heads.get(&ip).and_then(|b| b.iter().copied().filter(|b| *b < end).max())
            {
                w.at = ip;
                match self.unnumbered(w, ip, back, stack, out)? {
                    Some(after) => ip = after,
                    None => return Ok(true),
                }
                continue;
            }
            let at = ip;
            w.at = at;
            ip += 1;
            match &code[at] {
                OpCode::CONSTANT { constant } => push!(self.constant(w, *constant)?),
                OpCode::NIL => push!(V::Nil(None)),
                OpCode::NILS(n) => {
                    for _ in 0..*n {
                        push!(V::Nil(None));
                    }
                }
                OpCode::TRUE => push!(boolean(true)),
                OpCode::FALSE => push!(boolean(false)),
                OpCode::NEED(_) => {}
                OpCode::POP => {
                    pop!();
                }
                OpCode::POPS(n) | OpCode::CLOSE_UPVALUES(n) => {
                    for _ in 0..*n {
                        pop!();
                    }
                }
                // a RETURN(1) always follows RETURN_LOCAL, for `return a or b` to land on
                OpCode::GET_LOCAL { index } | OpCode::RETURN_LOCAL { index } => {
                    let s = stack.get(*index as usize).ok_or(NONSENSE)?.clone();
                    push!(self.local(w, &s, out)?)
                }
                OpCode::SET_LOCAL { index } => {
                    let v = pop!();
                    self.set_local(w, *index, v, stack, out)?;
                }
                OpCode::INCREMENT { index } => {
                    let step = pop!();
                    let s = stack.get(*index as usize).ok_or(NONSENSE)?.clone();
                    let v = self.local(w, &s, out)?;
                    let v = self.arith("+", v, step, out)?;
                    self.set_local(w, *index, v, stack, out)?;
                }
                OpCode::GET_UPVALUE { index } => push!(self.up(w, *index as usize)?),
                OpCode::GET_GLOBAL { constant } => {
                    let name = self.name(w, *constant)?;
                    let v = self.vm.globals.borrow().get_str(&name).copied().unwrap_or_default();
                    push!(match v {
                        Value::Nil if self.opts.functions.contains_key(&name) => {
                            V::Fn(Rc::new(Callee::Native(name)))
                        }
                        v => self.value(v, Place::Global(name))?,
                    })
                }
                OpCode::SET_GLOBAL { .. } | OpCode::DEFINE_GLOBAL { .. } => {
                    return fail("it sets a global, which a shader can only read: did you forget 'local'?")
                }
                OpCode::SET_UPVALUE { .. } => {
                    return fail("it sets a local from outside the function, which a shader can only read")
                }
                op @ (OpCode::ADD
                | OpCode::SUB
                | OpCode::MULTIPLY
                | OpCode::DIVIDE
                | OpCode::MODULUS
                | OpCode::POWER
                | OpCode::FLOOR_DIVIDE) => {
                    let sign = match op {
                        OpCode::ADD => "+",
                        OpCode::SUB => "-",
                        OpCode::MULTIPLY => "*",
                        OpCode::DIVIDE => "/",
                        OpCode::MODULUS => "%",
                        OpCode::POWER => "^",
                        _ => "//",
                    };
                    let b = pop!();
                    let a = pop!();
                    push!(self.arith(sign, a, b, out)?)
                }
                op @ (OpCode::BIT_AND
                | OpCode::BIT_OR
                | OpCode::BIT_XOR
                | OpCode::SHIFT_LEFT
                | OpCode::SHIFT_RIGHT) => {
                    let b = pop!();
                    let a = pop!();
                    push!(self.bits(op, a, b, out)?)
                }
                OpCode::BIT_NOT => {
                    let v = pop!();
                    push!(match v {
                        V::Lit(n) => V::Lit(!(n as i64) as f64),
                        v => {
                            let e = self.number(&v, "'~'")?;
                            self.set(out, format!("f32(~i32({e}))"), Ty::Num)
                        }
                    })
                }
                OpCode::NEGATE => {
                    let v = pop!();
                    push!(match v {
                        V::Lit(n) => V::Lit(-n),
                        v => match self.x(&v)? {
                            (_, Ty::Bool) => return fail("'-' wants a number, not true or false"),
                            (e, t) => self.set(out, format!("-{e}"), t),
                        },
                    })
                }
                OpCode::NOT => {
                    let v = pop!();
                    push!(match self.truth(&v).as_str() {
                        TRUE => boolean(false),
                        FALSE => boolean(true),
                        c => self.set(out, format!("!{c}"), Ty::Bool),
                    })
                }
                op @ (OpCode::EQUAL
                | OpCode::NOT_EQUAL
                | OpCode::LESS
                | OpCode::LESS_EQUAL
                | OpCode::GREATER
                | OpCode::GREATER_EQUAL) => {
                    let sign = match op {
                        OpCode::EQUAL => "==",
                        OpCode::NOT_EQUAL => "!=",
                        OpCode::LESS => "<",
                        OpCode::LESS_EQUAL => "<=",
                        OpCode::GREATER => ">",
                        _ => ">=",
                    };
                    let b = pop!();
                    let a = pop!();
                    push!(self.compare(sign, a, b, out)?)
                }
                OpCode::TABLE_GET_BY_CONSTANT { constant } => {
                    let key = self.name(w, *constant)?;
                    let v = pop!();
                    push!(self.field(v, Key::Name(key), out)?)
                }
                OpCode::TABLE_GET { depth } => {
                    let from = stack.len().checked_sub(*depth as usize + 1).ok_or(NONSENSE)?;
                    let keys = stack.split_off(from + 1);
                    let mut v = pop!();
                    for k in keys {
                        let key = match k.v {
                            V::Str(s) => Key::Name(s),
                            V::Lit(n) if n.fract() == 0. => Key::Index(n as i64),
                            _ => return fail("a table can only be read at a fixed key in a shader"),
                        };
                        v = self.field(v, key, out)?;
                    }
                    push!(v)
                }
                OpCode::TABLE_GET_FROM { .. } => {
                    return fail("a table can't be read like this in a shader")
                }
                OpCode::TABLE_SET { .. } | OpCode::DUP_N(_) => {
                    return fail("tables and a vector's fields can't be set in a shader: make a new vector")
                }
                OpCode::NEW_TABLE | OpCode::TABLE_INSERT { .. } | OpCode::TABLE_BUILD { .. } => {
                    return fail("tables can't be made in a shader")
                }
                OpCode::LENGTH => return fail("'#' can't be used in a shader"),
                OpCode::CONCAT => return fail("strings can't be used in a shader"),
                OpCode::VARARG { .. } => return fail("'...' can't be used in a shader"),
                OpCode::METHOD_GET { constant } => {
                    let name = self.name(w, *constant)?;
                    let v = pop!();
                    push!(match &v {
                        V::Table(..) => self.field(v.clone(), Key::Name(name), out)?,
                        _ => V::Method(name),
                    });
                    push!(v)
                }
                OpCode::CLOSURE { constant } => {
                    let Value::Function(f) = w.code.chunk.get_constant(*constant) else {
                        return fail(NONSENSE);
                    };
                    let mut ups = vec![];
                    while let Some(OpCode::REGISTER_UPVALUE { index, neighboring }) = code.get(ip) {
                        ip += 1;
                        let i = *index as usize;
                        ups.push(match stack.get(i) {
                            _ if !neighboring => self.up(w, i)?,
                            // `local function f` is about to be there
                            None => V::Itself,
                            Some(s) => {
                                let s = s.clone();
                                stack[i].captured = true;
                                self.local(w, &s, out)?
                            }
                        });
                    }
                    let code = Gc::as_ref(*f);
                    push!(V::Fn(Rc::new(Callee::Lua(Func { code, ups: Ups::Made(ups) }))))
                }
                OpCode::REGISTER_UPVALUE { .. } => return fail(NONSENSE),
                OpCode::CALL(n, want, spread) => {
                    // set for a last argument that is a call, too: then its values are open
                    if *spread && w.open.is_none() {
                        return fail("'...' can't be used in a shader");
                    }
                    let base = stack.len();
                    let got = self.call(w, *n, stack, out)?;
                    debug_assert!(stack.len() < base);
                    if *want == MULTIRET {
                        w.open = Some(stack.len());
                        for v in got {
                            push!(v);
                        }
                    } else {
                        let mut got = got.into_iter();
                        for _ in 0..(*want).max(1) {
                            push!(got.next().unwrap_or(V::Nil(None)));
                        }
                    }
                }
                // the RETURN after it does the returning
                OpCode::TAILCALL(n, spread) => {
                    // set for a last argument that is a call, too: then its values are open
                    if *spread && w.open.is_none() {
                        return fail("'...' can't be used in a shader");
                    }
                    let got = self.call(w, *n, stack, out)?;
                    w.open = Some(stack.len());
                    for v in got {
                        push!(v);
                    }
                }
                OpCode::RETURN(n) | OpCode::RETURN_OPEN(n) => {
                    let vals = self.take(w, *n, stack)?;
                    self.give(w, vals, out)?;
                    return Ok(true);
                }
                op @ (OpCode::GOTO_IF_FALSE(_) | OpCode::GOTO_IF_TRUE(_)) => {
                    let to = target(code, at).ok_or(NONSENSE)?;
                    // `until`
                    if let Some(l) = lp.as_deref_mut().filter(|l| l.test == Some(at)) {
                        let v = pop!();
                        let c = self.truth(&v);
                        if l.carry.is_some() {
                            push!(V::X(c, Ty::Bool));
                        } else {
                            out.push_str(&format!("if ({c}) {{ break; }}\n"));
                        }
                        l.exits.push(stack.clone());
                        return Ok(false);
                    }
                    if to > end || !matches!(code.get(ip), Some(OpCode::POP)) {
                        return fail(GOTO);
                    }
                    let and = matches!(op, OpCode::GOTO_IF_FALSE(_));
                    let a = pop!();
                    let v = self.either(w, and, a, ip + 1, to, stack, out)?;
                    push!(v);
                    ip = to;
                }
                OpCode::POP_AND_GOTO_IF_FALSE(_) => {
                    let to = target(code, at).ok_or(NONSENSE)?;
                    let v = pop!();
                    let c = self.truth(&v);
                    // a `while`'s condition
                    if let Some(l) = lp.as_deref_mut().filter(|l| l.test == Some(at)) {
                        if c != TRUE {
                            l.exits.push(stack.clone());
                            out.push_str(&format!("if (!{c}) {{ break; }}\n"));
                        }
                        continue;
                    }
                    if to > end {
                        return fail(GOTO);
                    }
                    // an `else`: the first half ends by jumping over it
                    let over = (to > ip && matches!(code[to - 1], OpCode::FORWARD(_)))
                        .then(|| target(code, to - 1))
                        .flatten()
                        .filter(|t| {
                            *t > to
                                && !lp.as_ref().is_some_and(|l| l.exit == *t || l.next == Some(*t))
                        });
                    if over.is_some_and(|t| t > end) {
                        return fail(GOTO);
                    }
                    let last = over.unwrap_or(to);
                    let first = if over.is_some() { to - 1 } else { to };
                    // known already: `if k then` for an argument that isn't given
                    if c == TRUE || c == FALSE {
                        let (from, until) = if c == TRUE { (ip, first) } else { (to, last) };
                        if self.walk(w, from, until, stack, out, lp.as_deref_mut())? {
                            return Ok(true);
                        }
                        ip = last;
                        continue;
                    }
                    self.hoist(w, &code[ip..last], stack, out)?;
                    let mut ways = vec![];
                    out.push_str(&format!("if ({c}) {{\n"));
                    let mut s = stack.clone();
                    if !self.walk(w, ip, first, &mut s, out, lp.as_deref_mut())? {
                        ways.push(s);
                    }
                    let mut s = stack.clone();
                    let mut ended = false;
                    if last > to {
                        out.push_str("} else {\n");
                        ended = self.walk(w, to, last, &mut s, out, lp.as_deref_mut())?;
                    }
                    if !ended {
                        ways.push(s);
                    }
                    out.push_str("}\n");
                    if ways.is_empty() {
                        return Ok(true);
                    }
                    merge(stack, &ways);
                    ip = last;
                }
                OpCode::FOR_NUMERIC(_) => {
                    let after = target(code, at).filter(|t| *t <= end).ok_or(GOTO)?;
                    self.numbered(w, ip, after, stack, out)?;
                    ip = after;
                }
                OpCode::FORWARD(_) => {
                    let to = target(code, at).ok_or(NONSENSE)?;
                    match lp.as_deref_mut() {
                        Some(l) if l.exit == to => {
                            l.exits.push(stack.clone());
                            out.push_str("break;\n");
                            return Ok(true);
                        }
                        Some(l) if l.next == Some(to) => {
                            self.next_turn(w, l, stack, out);
                            out.push_str("continue;\n");
                            return Ok(true);
                        }
                        _ if to == ip => {}
                        _ => return fail(GOTO),
                    }
                }
                OpCode::REWIND(_) => return fail(GOTO),
                OpCode::FOR_GENERIC { .. } => {
                    return fail("only 'for i = a, b' loops can be used in a shader")
                }
                OpCode::FORLOOP(..)
                | OpCode::DEFINE_LOCAL { .. }
                | OpCode::PRINT
                | OpCode::META(_)
                | OpCode::LITERAL { .. } => return fail(NONSENSE),
            }
        }
        Ok(false)
    }

    /// A `for i = a, b, step` whose body starts at `ip`; its FORLOOP is just before
    /// `after`, and past that is the POPS of its three hidden values.
    fn numbered(
        &mut self,
        w: &mut Walk<'gc>,
        ip: usize,
        after: usize,
        stack: &mut Stack<'gc>,
        out: &mut String,
    ) -> Res<()> {
        let code: &'gc [OpCode] = &w.code.chunk.code;
        if !matches!(code[after - 1], OpCode::FORLOOP(..)) {
            return fail(NONSENSE);
        }
        self.calls += 1;
        self.hoist(w, &code[ip..after], stack, out)?;
        let h = stack.len().checked_sub(3).ok_or(NONSENSE)?;
        let vals: Vec<V> = stack[h..].iter().map(|s| s.v.clone()).collect();
        let mut e = vec![];
        for v in &vals {
            e.push(self.number(v, "'for'")?);
        }
        let (n, i) = (self.id("n"), self.id("i"));
        let max = self.opts.max_turns;
        // the position comes from the turn, so that no error adds up
        let mut turns = max;
        let mut leave = String::new();
        match vals[..] {
            [V::Lit(a), V::Lit(b), V::Lit(step)] => {
                // as many turns as Lua takes, also where 0.1 + 0.1 + 0.1 > 0.3
                let done = |i: f64| if step < 0. { i < b } else { i > b };
                (turns, _) = std::iter::successors(Some(a), |i| Some(i + step))
                    .take(max as usize + 1)
                    .take_while(|i| !done(*i))
                    .fold((0, 0.), |(n, _), i| (n + 1, i));
                if turns > max {
                    return fail(format!("this loop goes around more than {max} times, the most a shader's may"));
                }
            }
            _ => {
                let past = match vals[2] {
                    V::Lit(s) if s >= 0. => format!("{i} > {}", e[1]),
                    V::Lit(_) => format!("{i} < {}", e[1]),
                    _ => format!("select({i} > {}, {i} < {}, {} < 0.0)", e[1], e[1], e[2]),
                };
                leave = format!("if ({past}) {{ break; }}\n");
            }
        }
        out.push_str(&format!(
            "for (var {n} = 0; {n} < {turns}; {n}++) {{\nlet {i} = {} + f32({n}) * {};\n{leave}",
            e[0], e[2]
        ));
        let mut inside = stack.clone();
        inside.push(Slot::new(V::X(i, Ty::Num)));
        let mut l = Loop {
            next: Some(after - 1),
            exit: after + 1,
            test: None,
            carry: None,
            exits: vec![stack.clone()],
            nexts: vec![],
        };
        if !self.walk(w, ip, after - 1, &mut inside, out, Some(&mut l))? {
            l.nexts.push(inside);
        }
        out.push_str("}\n");
        self.around_again(stack, &l.nexts)?;
        merge(stack, &l.exits);
        Ok(())
    }

    /// The `while` or `repeat` from `ip` to the REWIND at `back`. Where the code goes
    /// on after it, or None if it doesn't.
    fn unnumbered(
        &mut self,
        w: &mut Walk<'gc>,
        ip: usize,
        back: usize,
        stack: &mut Stack<'gc>,
        out: &mut String,
    ) -> Res<Option<usize>> {
        let code: &'gc [OpCode] = &w.code.chunk.code;
        // the one jump that leaves by the condition: to just past the REWIND
        let mut tests = (ip..back).filter(|i| {
            matches!(code[*i], OpCode::POP_AND_GOTO_IF_FALSE(_) | OpCode::GOTO_IF_TRUE(_))
                && target(code, *i) == Some(back + 1)
        });
        let (Some(test), None) = (tests.next(), tests.next()) else { return fail(GOTO) };
        let is_while = matches!(code[test], OpCode::POP_AND_GOTO_IF_FALSE(_));
        self.calls += 1;
        self.hoist(w, &code[ip..back], stack, out)?;
        let n = self.id("n");
        let max = self.opts.max_turns;
        let mut l = Loop {
            next: is_while.then_some(back),
            exit: back + 1,
            test: Some(test),
            carry: None,
            exits: vec![],
            nexts: vec![],
        };
        if !is_while {
            // both ways out of a `repeat` drop the condition, and its body's locals
            l.exit += if back - test == 3 { 2 } else { 1 };
            l.next = self.until(w, ip, back);
        }
        let Some(cond) = l.next.filter(|_| !is_while) else {
            out.push_str(&format!("for (var {n} = 0; {n} < {max}; {n}++) {{\n"));
            let mut inside = stack.clone();
            if !self.walk(w, ip, back, &mut inside, out, Some(&mut l))? {
                l.nexts.push(inside);
            }
            out.push_str("}\n");
            return self.left(stack, &l);
        };

        // A `repeat` with a `continue`, which goes to the condition: that is WGSL's
        // `continuing`. The condition can use the body's locals, but `continuing`
        // can't see names from the body, so they get `var`s outside the loop.
        let prefix = self.id("k");
        l.carry = Some((prefix.clone(), stack.len()));
        let (mut body, mut inside) = (String::new(), stack.clone());
        if !self.walk(w, ip, cond, &mut inside, &mut body, Some(&mut l))? {
            self.next_turn(w, &mut l, &inside, &mut body);
        }
        let mut carried = vec![];
        let mut last = String::new();
        if let Some(way) = l.nexts.first() {
            let mut s = way.clone();
            merge(&mut s, &l.nexts);
            for i in stack.len()..s.len() {
                let mut tys = l.nexts.iter().map(|way| way.get(i).and_then(|s| carries(w, s)));
                let first = tys.next().flatten().map(|c| c.1);
                let same = tys.all(|t| t.map(|c| c.1) == first);
                s[i] = Slot::new(match first.filter(|_| same) {
                    Some(t) => {
                        out.push_str(&format!("var {prefix}{i}: {};\n", t.wgsl()));
                        carried.push(i);
                        V::X(format!("{prefix}{i}"), t)
                    }
                    None => V::Nil(Some("a local that 'continue' may skip".into())),
                });
            }
            self.walk(w, cond, back, &mut s, &mut last, Some(&mut l))?;
            let c = self.truth(&s.pop().ok_or(NONSENSE)?.v);
            last = format!("continuing {{\n{last}{n}++;\nbreak if ({c} || {n} >= {max});\n}}\n");
        }
        out.push_str(&format!("var {n} = 0;\nloop {{\n"));
        for line in body.lines() {
            // `@3 = x;` carries slot 3, if the condition gets to see it
            match line.strip_prefix(&format!("@{prefix}")) {
                Some(l) => {
                    let i = l.split(' ').next().and_then(|i| i.parse().ok());
                    if i.is_some_and(|i| carried.contains(&i)) {
                        out.push_str(&format!("{prefix}{l}\n"));
                    }
                }
                None => {
                    out.push_str(line);
                    out.push('\n');
                }
            }
        }
        out.push_str(&last);
        out.push_str("}\n");
        self.left(stack, &l)
    }

    /// After a loop: what is known of its locals, and where the code goes on.
    fn left(&self, stack: &mut Stack<'gc>, l: &Loop<'gc>) -> Res<Option<usize>> {
        self.around_again(stack, &l.nexts)?;
        if l.exits.is_empty() {
            return Ok(None);
        }
        merge(stack, &l.exits);
        Ok(Some(l.exit))
    }

    /// A loop's body was read once, as its first turn. That stands for all of them
    /// unless a local that had a value then is nil in the next.
    fn around_again(&self, before: &Stack<'gc>, nexts: &[Stack<'gc>]) -> Res<()> {
        let lost = |way: &Stack<'gc>| before.iter().zip(way).any(|(b, a)| b.set && !a.set);
        if nexts.iter().any(lost) {
            return fail("a local is set to nil in a loop, which a shader can't follow");
        }
        Ok(())
    }

    /// Where the condition of the `repeat` from `ip` to `back` starts, if a `continue`
    /// goes there. Only a `continue` of a `repeat` has NILS just before its jump.
    fn until(&self, w: &Walk<'gc>, ip: usize, back: usize) -> Option<usize> {
        let code = &w.code.chunk.code;
        let inner: Vec<(usize, usize)> = w
            .heads
            .iter()
            .flat_map(|(h, bs)| bs.iter().map(|b| (*h, *b)))
            .filter(|(h, b)| *h >= ip && *b < back)
            .collect();
        (ip + 1..back)
            .filter(|i| matches!(code[*i], OpCode::FORWARD(_)) && matches!(code[*i - 1], OpCode::NILS(_)))
            .filter_map(|i| target(code, i))
            .find(|t| !inner.iter().any(|(h, b)| h <= t && t <= b))
    }

    /// This turn of the loop is over.
    fn next_turn(&self, w: &Walk<'gc>, l: &mut Loop<'gc>, stack: &Stack<'gc>, out: &mut String) {
        if let Some((prefix, base)) = &l.carry {
            for (i, s) in stack.iter().enumerate().skip(*base) {
                if let Some((e, _)) = carries(w, s) {
                    out.push_str(&format!("@{prefix}{i} = {e};\n"));
                }
            }
        }
        l.nexts.push(stack.clone());
    }

    /// `a and ...`, `a or ...`, where `...` is `code[ip..end]`.
    #[allow(clippy::too_many_arguments)]
    fn either(
        &mut self,
        w: &mut Walk<'gc>,
        and: bool,
        a: V<'gc>,
        ip: usize,
        end: usize,
        stack: &mut Stack<'gc>,
        out: &mut String,
    ) -> Res<V<'gc>> {
        let c = self.truth(&a);
        // which side it is, is known: a number or a vector is always true
        if c == TRUE || c == FALSE {
            if (c == TRUE) != and {
                return Ok(a);
            }
            return self.side(w, ip, end, stack, out);
        }
        let (calls, mut rhs) = (self.calls, String::new());
        let mut b = self.side(w, ip, end, stack, &mut rhs)?;
        if self.calls == calls {
            // pure and cheap, so both sides are simply worked out
            out.push_str(&rhs);
        } else {
            // worth not doing: `var r; if (c) { ... r = b; }`
            let mut keep = |this: &mut Self, e: &str, t: Ty| {
                let r = this.id("r");
                out.push_str(&format!("var {r}: {};\n", t.wgsl()));
                rhs.push_str(&format!("{r} = {e};\n"));
                r
            };
            b = match b {
                V::X(e, t) => V::X(keep(self, &e, t), t),
                V::When(d, e, t) => V::When(keep(self, &d, Ty::Bool), keep(self, &e, t), t),
                b => b,
            };
            let not = if and { "" } else { "!" };
            out.push_str(&format!("if ({not}{c}) {{\n{rhs}}}\n"));
        }
        Ok(match (and, a, b) {
            (true, _, V::Nil(n)) => V::Nil(n),
            (true, _, V::X(d, Ty::Bool)) => self.set(out, format!("{c} && {d}"), Ty::Bool),
            (true, _, V::When(d, x, t)) => {
                V::When(self.name_of(out, format!("{c} && {d}"), Ty::Bool), x, t)
            }
            (true, _, b) => {
                let (x, t) = self.x(&b)?;
                V::When(c, x, t)
            }
            (false, a, V::Nil(_)) => a,
            (false, V::X(..), V::X(d, Ty::Bool)) => self.set(out, format!("{c} || {d}"), Ty::Bool),
            (false, V::X(..), _) => return fail("'or' picks between true/false and something else"),
            (false, V::When(_, x, s), b) => {
                let (d, y, t) = match b {
                    V::When(d, y, t) => (Some(d), y, t),
                    b => {
                        let (y, t) = self.x(&b)?;
                        (None, y, t)
                    }
                };
                if s != t {
                    return fail(format!("'and'/'or' picks between {} and {}", s.lua(), t.lua()));
                }
                let e = self.name_of(out, format!("select({y}, {x}, {c})"), t);
                match d {
                    Some(d) => V::When(self.name_of(out, format!("{c} || {d}"), Ty::Bool), e, t),
                    None => V::X(e, t),
                }
            }
            _ => return fail(NONSENSE),
        })
    }

    /// The value of the right-hand side in `code[ip..end]`.
    fn side(
        &mut self,
        w: &mut Walk<'gc>,
        ip: usize,
        end: usize,
        stack: &mut Stack<'gc>,
        out: &mut String,
    ) -> Res<V<'gc>> {
        let base = stack.len();
        self.walk(w, ip, end, stack, out, None)?;
        // `return a and f()`: the call is a tail call, but gives one value here
        w.open = None;
        stack.truncate(base + 1);
        Ok(stack.pop().filter(|_| stack.len() == base).map_or(V::Nil(None), |s| s.v))
    }

    fn name_of(&mut self, out: &mut String, e: String, t: Ty) -> String {
        match self.set(out, e, t) {
            V::X(n, _) => n,
            _ => unreachable!(),
        }
    }

    /// Have these functions written into the shader.
    fn need(&mut self, helpers: &[&'static str]) {
        for h in helpers {
            if !self.helpers.contains(h) {
                self.helpers.push(h);
            }
        }
    }

    fn arith(&mut self, sign: &str, a: V<'gc>, b: V<'gc>, out: &mut String) -> Res<V<'gc>> {
        if let (V::Lit(a), V::Lit(b)) = (&a, &b) {
            // WGSL refuses some of these, 1 / 0 for one
            return Ok(V::Lit(match sign {
                "+" => a + b,
                "-" => a - b,
                "*" => a * b,
                "/" => a / b,
                "%" => a - b * (a / b).floor(),
                "^" => a.powf(*b),
                _ => (a / b).floor(),
            }));
        }
        let ((x, s), (y, t)) = (self.x(&a)?, self.x(&b)?);
        let ty = match (s, t) {
            (Ty::Quat, Ty::Quat) if sign == "*" => {
                self.need(&[QMUL]);
                return Ok(self.set(out, format!("silt_qmul({x}, {y})"), s));
            }
            (Ty::Quat, Ty::Vec(3)) if sign == "*" => {
                self.need(&[QROT]);
                return Ok(self.set(out, format!("silt_qrot({x}, {y})"), t));
            }
            (Ty::Num, Ty::Num) => Ty::Num,
            (Ty::Vec(n), Ty::Vec(m)) if n == m => s,
            (Ty::Vec(_), Ty::Num) => s,
            (Ty::Num, Ty::Vec(_)) => t,
            _ => return fail(format!("'{sign}' between {} and {}", s.lua(), t.lua())),
        };
        let e = match sign {
            "%" => format!("{x} - {y} * floor({x} / {y})"),
            "//" => format!("floor({x} / {y})"),
            "^" if ty != Ty::Num => return fail("'^' wants numbers"),
            // `pow` is no good for a negative number
            "^" => match b {
                V::Lit(n) if n == 2. => format!("{x} * {x}"),
                V::Lit(n) if n == 3. => format!("{x} * {x} * {x}"),
                _ => {
                    self.need(&[POW]);
                    format!("silt_pow({x}, {y})")
                }
            },
            _ => format!("{x} {sign} {y}"),
        };
        Ok(self.set(out, e, ty))
    }

    /// Whole numbers up to 2^24 are exact in an f32; these go through an i32.
    fn bits(&mut self, op: &OpCode, a: V<'gc>, b: V<'gc>, out: &mut String) -> Res<V<'gc>> {
        if let (V::Lit(a), V::Lit(b)) = (&a, &b) {
            let (a, b) = (*a as i64, *b as i64);
            let shift = |by: i64| match by {
                -63..=-1 => ((a as u64) >> -by) as i64,
                0..=63 => ((a as u64) << by) as i64,
                _ => 0,
            };
            return Ok(V::Lit(match op {
                OpCode::BIT_AND => a & b,
                OpCode::BIT_OR => a | b,
                OpCode::BIT_XOR => a ^ b,
                OpCode::SHIFT_LEFT => shift(b),
                _ => shift(-b),
            } as f64));
        }
        let sign = match op {
            OpCode::BIT_AND => "&",
            OpCode::BIT_OR => "|",
            OpCode::BIT_XOR => "^",
            OpCode::SHIFT_LEFT => "<<",
            _ => ">>",
        };
        let what = if sign == "^" { "'~'".into() } else { format!("'{sign}'") };
        let (x, y) = (self.number(&a, &what)?, self.number(&b, &what)?);
        let e = match sign {
            "<<" | ">>" => format!("f32(i32({x}) {sign} (u32({y}) & 31u))"),
            _ => format!("f32(i32({x}) {sign} i32({y}))"),
        };
        Ok(self.set(out, e, Ty::Num))
    }

    fn compare(&mut self, sign: &str, a: V<'gc>, b: V<'gc>, out: &mut String) -> Res<V<'gc>> {
        let same = sign == "==" || sign == "!=";
        match (&a, &b) {
            (V::Lit(a), V::Lit(b)) => {
                return Ok(boolean(match sign {
                    "==" => a == b,
                    "!=" => a != b,
                    "<" => a < b,
                    "<=" => a <= b,
                    ">" => a > b,
                    _ => a >= b,
                }))
            }
            (V::Nil(_), V::Nil(_)) if same => return Ok(boolean(sign == "==")),
            (V::Nil(_), v) | (v, V::Nil(_)) if same && !matches!(v, V::When(..)) => {
                return Ok(boolean(sign == "!="))
            }
            _ => {}
        }
        let ((x, s), (y, t)) = (self.x(&a)?, self.x(&b)?);
        let e = match (s, t) {
            (Ty::Num, Ty::Num) => format!("{x} {sign} {y}"),
            (Ty::Bool, Ty::Bool) if same => format!("{x} {sign} {y}"),
            _ if s == t && s.fields() > 0 && same => {
                format!("{}all({x} == {y})", if sign == "==" { "" } else { "!" })
            }
            _ => return fail(format!("'{sign}' between {} and {}", s.lua(), t.lua())),
        };
        Ok(self.set(out, e, Ty::Bool))
    }

    /// The top `n` values, the last of which may be all a call gave.
    fn take(&mut self, w: &mut Walk<'gc>, n: u8, stack: &mut Stack<'gc>) -> Res<Vec<V<'gc>>> {
        let from = match w.open.take() {
            Some(base) => (base + 1).checked_sub(n as usize),
            None => stack.len().checked_sub(n as usize),
        };
        let from = from.filter(|f| *f <= stack.len()).ok_or(NONSENSE)?;
        Ok(stack.split_off(from).into_iter().map(|s| s.v).collect())
    }

    fn call(
        &mut self,
        w: &mut Walk<'gc>,
        n: u8,
        stack: &mut Stack<'gc>,
        out: &mut String,
    ) -> Res<Vec<V<'gc>>> {
        let args = self.take(w, n, stack)?;
        let f = stack.pop().ok_or(NONSENSE)?.v;
        match f {
            V::Method(m) => self.method(&m, args, out),
            V::Fn(c) => match &*c {
                Callee::Native(name) => self.native(name, args, out),
                Callee::Lua(func) => self.call_lua(func, args, out),
            },
            V::Nil(None) => fail("it calls nil"),
            V::Nil(Some(n)) => fail(format!("it calls {n}, which is nil")),
            V::Table(Value::Table(t), _) => {
                match calls(&t).and_then(|f| self.natives.get(&f)).cloned() {
                    Some(name) => self.native(&name, args, out),
                    None => fail("a table is called, which a shader can't do"),
                }
            }
            v => fail(format!("it calls {}", self.x(&v)?.1.lua())),
        }
    }

    fn call_lua(
        &mut self,
        func: &Func<'gc>,
        args: Vec<V<'gc>>,
        out: &mut String,
    ) -> Res<Vec<V<'gc>>> {
        self.calls += 1;
        let mut c = Crossing::default();
        let mut inner = vec![];
        for a in args.iter().take(func.code.arity as usize) {
            inner.push(self.cross(a, &mut c)?);
        }
        let func = self.cross_fn(func, &mut c)?;
        let name = func.code.name.clone().unwrap_or_default();
        let (id, tys) = match self.made.get(&c.key) {
            Some(Some(made)) => made.clone(),
            Some(None) => {
                return fail(match name.as_str() {
                    "" => "it calls itself, which a shader can't do".into(),
                    n => format!("'{n}' calls itself, which a shader can't do"),
                })
            }
            None => {
                let plain: String = name.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
                let id = format!("{}{plain}", self.id("f"));
                self.made.insert(c.key.clone(), None);
                let tys = self.body(&func, inner, c.params, &id, false)?;
                self.made.insert(c.key, Some((id.clone(), tys.clone())));
                (id, tys)
            }
        };
        let r = self.name_of(out, format!("{id}({})", c.args.join(", ")), Ty::Num);
        Ok(match tys[..] {
            [t] => vec![V::X(r, t)],
            _ => tys.iter().enumerate().map(|(i, t)| V::X(format!("{r}.r{i}"), *t)).collect(),
        })
    }

    /// `v` as the function it is passed to sees it: what is worked out here becomes a
    /// parameter there, and what is known stays known.
    fn cross(&mut self, v: &V<'gc>, c: &mut Crossing) -> Res<V<'gc>> {
        Ok(match v {
            V::X(..) | V::Lit(_) | V::When(..) => {
                let (e, t) = self.x(v)?;
                let n = format!("a{}_", c.params.len());
                c.params.push(format!("{n}: {}", t.wgsl()));
                c.args.push(e);
                c.key.push_str(t.short());
                c.key.push(' ');
                V::X(n, t)
            }
            V::Fn(f) => match &**f {
                Callee::Native(n) => {
                    c.key.push_str(&format!("{n:?} "));
                    v.clone()
                }
                Callee::Lua(f) => V::Fn(Rc::new(Callee::Lua(self.cross_fn(f, c)?))),
            },
            V::Table(t, _) => {
                if let Value::Table(t) = t {
                    c.key.push_str(&format!("{:p} ", Gc::as_ptr(*t)));
                }
                v.clone()
            }
            V::Str(s) => {
                c.key.push_str(&format!("{s:?} "));
                v.clone()
            }
            V::Nil(_) | V::Method(_) | V::Itself | V::Other(_) => {
                c.key.push_str("- ");
                v.clone()
            }
        })
    }

    fn cross_fn(&mut self, f: &Func<'gc>, c: &mut Crossing) -> Res<Func<'gc>> {
        c.key.push_str(&format!("{:p}(", f.code));
        let ups = match &f.ups {
            Ups::Live(place, closure) => {
                // the closure itself: there can be many ways to it, without end for one
                // that captured itself
                if let Some(closure) = closure {
                    c.key.push_str(&format!("{:p}", Gc::as_ptr(*closure)));
                }
                Ups::Live(place.clone(), *closure)
            }
            Ups::Made(vs) => {
                Ups::Made(vs.iter().map(|v| self.cross(v, c)).collect::<Res<Vec<_>>>()?)
            }
        };
        c.key.push_str(") ");
        Ok(Func { code: f.code, ups })
    }

    /// WGSL works out what only has constants in it before the shader runs, and
    /// refuses the shader over a `sqrt(-1)`. From a `var` it isn't constant.
    fn at_runtime(&mut self, args: &mut [(String, Ty)], out: &mut String) {
        if let [(e, Ty::Num), ..] = args {
            if e.starts_with(|c: char| c.is_ascii_digit() || c == '(') && e.ends_with(['f', ')']) {
                let n = self.id("t");
                out.push_str(&format!("var {n} = {e};\n"));
                *e = n;
            }
        }
    }

    fn is_quat(&self, v: Option<&V<'gc>>) -> bool {
        matches!(v, Some(V::X(_, Ty::Quat)))
    }

    fn native(&mut self, full: &str, args: Vec<V<'gc>>, out: &mut String) -> Res<Vec<V<'gc>>> {
        let opts = self.opts;
        if let Some(fs) = opts.functions.get(full) {
            self.calls += 1;
            let xs = args.iter().map(|a| self.x(a)).collect::<Res<Vec<_>>>()?;
            let fits = |f: &&HostFn| f.params.iter().eq(xs.iter().map(|x| &x.1));
            let Some(f) = fs.iter().find(fits) else {
                let list = |tys: &mut dyn Iterator<Item = Ty>| {
                    let tys: Vec<_> = tys.map(|t| t.lua()).collect();
                    if tys.is_empty() { "nothing".into() } else { tys.join(", ") }
                };
                let takes: Vec<_> = fs.iter().map(|f| list(&mut f.params.iter().copied())).collect();
                let given = list(&mut xs.iter().map(|x| x.1));
                return fail(format!("'{full}' takes {}, not {given}", takes.join(" or ")));
            };
            let xs: Vec<_> = xs.into_iter().map(|x| x.0).collect();
            return Ok(vec![self.set(out, format!("{}({})", f.wgsl, xs.join(", ")), f.ret)]);
        }
        let full = opts.aliases.get(full).map_or(full, |s| s.as_str());
        if let Some(m) = full.strip_prefix("vec.") {
            return self.method(m, args, out);
        }
        if let "vec2" | "vec3" | "vec4" = full {
            let t = Ty::Vec(full.as_bytes()[3] - b'0');
            let mut es = vec![];
            for i in 0..full.as_bytes()[3] - b'0' {
                es.push(match args.get(i as usize) {
                    Some(a) => self.number(a, full)?,
                    None => "0.0f".into(),
                });
            }
            return Ok(vec![self.set(out, format!("{}({})", t.wgsl(), es.join(", ")), t)]);
        }
        if full == "quat" || full.starts_with("quat.") {
            let (e, t) = self.make_quat(full, &args)?;
            return Ok(vec![self.set(out, e, t)]);
        }
        if let "pairs" | "ipairs" | "next" = full {
            return fail("only 'for i = a, b' loops can be used in a shader");
        }
        let Some(name) = full.strip_prefix("math.") else {
            return fail(format!("'{full}' can't be called from a shader"));
        };
        let known = matches!(name, "min" | "max" | "log" | "atan" | "fmod" | "modf");
        if plain(name).is_none() && !known {
            return fail(format!("'{full}' can't be called from a shader"));
        }
        if args.is_empty() {
            return fail(format!("'{full}' of nothing"));
        }
        if let ([V::Lit(n)], Some((_, f))) = (&args[..], plain(name)) {
            return Ok(vec![V::Lit(f(*n))]);
        }
        let mut xs = args.iter().map(|a| self.x(a)).collect::<Res<Vec<_>>>()?;
        if xs.iter().any(|x| x.1 == Ty::Bool) {
            return fail(format!("'{full}' wants a number, not true or false"));
        }
        if xs.iter().any(|x| x.1 == Ty::Quat) {
            return fail(format!("'{full}' wants a number, not a quat"));
        }
        self.at_runtime(&mut xs, out);
        let (first, t) = xs[0].clone();
        // these work on every component of a vector; the rest only take numbers
        if let Some((f, _)) = plain(name) {
            return Ok(vec![self.set(out, format!("{f}({first})"), t)]);
        }
        if let "min" | "max" = name {
            let mut e = first;
            for (x, s) in &xs[1..] {
                if *s != t {
                    return fail(format!("'{full}' between {} and {}", t.lua(), s.lua()));
                }
                e = format!("{name}({e}, {x})");
            }
            return Ok(vec![self.set(out, e, t)]);
        }
        if let Some(x) = xs.iter().find(|x| x.1 != Ty::Num) {
            return fail(format!("'{full}' wants a number, not {}", x.1.lua()));
        }
        let second = xs.get(1).map(|x| &x.0);
        let e = match (name, second) {
            ("log", None) => format!("log({first})"),
            ("log", Some(b)) => format!("log({first}) / {}", {
                let mut b = [(b.clone(), Ty::Num)];
                self.at_runtime(&mut b, out);
                format!("log({})", b[0].0)
            }),
            ("atan", None) => format!("atan({first})"),
            ("atan", Some(x)) => format!("atan2({first}, {x})"),
            ("fmod", Some(b)) => format!("{first} - {b} * trunc({first} / {b})"),
            ("fmod", None) => return fail("'math.fmod' takes two numbers"),
            _ => {
                let whole = self.set(out, format!("trunc({first})"), Ty::Num);
                let rest = self.set(out, format!("{first} - trunc({first})"), Ty::Num);
                return Ok(vec![whole, rest]);
            }
        };
        Ok(vec![self.set(out, e, Ty::Num)])
    }

    /// `quat(..)`, `quat.axis(..)`...
    fn make_quat(&mut self, full: &str, args: &[V<'gc>]) -> Res<(String, Ty)> {
        let none = |i: usize| matches!(args.get(i), None | Some(V::Nil(None)));
        let arg = |i: usize, want: Ty| match args.get(i) {
            None => fail(format!("'{full}' wants {} more", want.lua())),
            Some(a) => match self.x(a)? {
                (e, t) if t == want => Ok(e),
                (_, t) => fail(format!("'{full}' wants {}, not {}", want.lua(), t.lua())),
            },
        };
        let nums = |n: usize| -> Res<String> {
            Ok((0..n).map(|i| arg(i, Ty::Num)).collect::<Res<Vec<_>>>()?.join(", "))
        };
        let v3 = Ty::Vec(3);
        let e = match full {
            "quat" if (0..4).all(none) => "vec4<f32>(0.0f, 0.0f, 0.0f, 1.0f)".into(),
            "quat" => format!("vec4<f32>({})", nums(4)?),
            "quat.axis" => {
                let e = format!("silt_qaxis({}, {})", arg(0, v3)?, arg(1, Ty::Num)?);
                self.need(&[UNIT, QAXIS]);
                e
            }
            "quat.euler" => {
                let e = format!("silt_qeuler({})", nums(3)?);
                self.need(&[QEULER]);
                e
            }
            "quat.between" => {
                let e = format!("silt_qbetween({}, {})", arg(0, v3)?, arg(1, v3)?);
                self.need(&[UNIT, ACROSS, QBETWEEN]);
                e
            }
            "quat.look" => {
                let up = if none(1) { "vec3<f32>(0.0f, 1.0f, 0.0f)".into() } else { arg(1, v3)? };
                let e = format!("silt_qlook({}, {up})", arg(0, v3)?);
                self.need(&[UNIT, ACROSS, QLOOK]);
                e
            }
            _ => return fail(format!("'{full}' can't be called from a shader")),
        };
        Ok((e, Ty::Quat))
    }

    fn method(&mut self, name: &str, args: Vec<V<'gc>>, out: &mut String) -> Res<Vec<V<'gc>>> {
        // the VM doesn't look at an argument here
        let n = if name == "angle" && self.is_quat(args.first()) { 1 } else { args.len() };
        let xs = args[..n].iter().map(|a| self.x(a)).collect::<Res<Vec<_>>>()?;
        let Some((v, t)) = xs.first().cloned().filter(|x| x.1.fields() > 0) else {
            let of = xs.first().map_or("nothing", |x| x.1.lua());
            return fail(format!("':{name}()' of {of}"));
        };
        let n = t.fields();
        let other = |i: usize, want: Ty| match xs.get(i) {
            Some((e, t)) if *t == want => Ok(e.clone()),
            Some((_, t)) => fail(format!("':{name}()' wants {}, not {}", want.lua(), t.lua())),
            None => fail(format!("':{name}()' wants {}", want.lua())),
        };
        // a bound for every component, or one for all
        let bound = |i: usize| match xs.get(i) {
            Some((e, Ty::Num)) => Ok(format!("{}({e})", t.wgsl())),
            _ => other(i, t),
        };
        let (e, ty) = match name {
            // a quat has the four methods below and `with_*` in common with a vec4
            "lerp" | "slerp" if t == Ty::Quat => {
                let e = format!("silt_q{name}({v}, {}, {})", other(1, t)?, other(2, Ty::Num)?);
                self.need(&[QLERP]);
                if name == "slerp" {
                    self.need(&[QSLERP]);
                }
                (e, t)
            }
            "inverse" if t == Ty::Quat => (format!("vec4<f32>(-{v}.xyz, {v}.w)"), t),
            "axis" | "angle" if t == Ty::Quat => {
                self.need(&[QTURN]);
                match name {
                    "axis" => (format!("silt_qturn({v}).xyz"), Ty::Vec(3)),
                    _ => (format!("silt_qturn({v}).w"), Ty::Num),
                }
            }
            "euler" if t == Ty::Quat => {
                self.need(&[QANGLES]);
                let e = self.name_of(out, format!("silt_qangles({v})"), Ty::Vec(3));
                return Ok(["x", "y", "z"].map(|c| V::X(format!("{e}.{c}"), Ty::Num)).into());
            }
            "distance" | "min" | "max" | "abs" | "floor" | "clamp" | "project" | "unpack"
                if t == Ty::Quat =>
            {
                return fail(format!("':{name}()' of a quat: only vectors have it"));
            }
            "length" => (format!("length({v})"), Ty::Num),
            "length_squared" => (format!("dot({v}, {v})"), Ty::Num),
            // of nothing it is nothing, not a division by zero
            "normalize" => (format!("{v} / max(length({v}), 1e-20f)"), t),
            "dot" => (format!("dot({v}, {})", other(1, t)?), Ty::Num),
            "distance" => (format!("distance({v}, {})", other(1, t)?), Ty::Num),
            "cross" if n == 3 => (format!("cross({v}, {})", other(1, t)?), t),
            "reflect" if n < 4 => (format!("reflect({v}, {})", other(1, t)?), t),
            "lerp" => {
                let (b, k) = (other(1, t)?, other(2, Ty::Num)?);
                (format!("{v} + ({b} - {v}) * {k}"), t)
            }
            "min" | "max" => (format!("{name}({v}, {})", other(1, t)?), t),
            "abs" | "floor" => (format!("{name}({v})"), t),
            "clamp" => (format!("min(max({v}, {}), {})", bound(1)?, bound(2)?), t),
            "project" => {
                let b = other(1, t)?;
                (format!("{b} * (dot({v}, {b}) / dot({b}, {b}))"), t)
            }
            "angle" => {
                let b = other(1, t)?;
                let cos = format!("dot({v}, {b}) / (length({v}) * length({b}))");
                (format!("acos(clamp({cos}, -1.0f, 1.0f))"), Ty::Num)
            }
            "with_x" | "with_y" | "with_z" | "with_w" => {
                let c = &name[5..];
                if "xyzw".find(c).map_or(true, |i| i >= n) {
                    return fail(format!("'{c}' is not a field of {}", &t.lua()[2..]));
                }
                let new = other(1, Ty::Num)?;
                let es: Vec<_> = "xyzw"[..n]
                    .chars()
                    .map(|i| if c.starts_with(i) { new.clone() } else { format!("{v}.{i}") })
                    .collect();
                (format!("{}({})", t.wgsl(), es.join(", ")), t)
            }
            "unpack" => {
                let mut parts = vec![];
                for c in "xyzw"[..n].chars() {
                    parts.push(self.set(out, format!("{v}.{c}"), Ty::Num));
                }
                return Ok(parts);
            }
            _ => return fail(format!("':{name}()' of {} can't be used in a shader", t.lua())),
        };
        Ok(vec![self.set(out, e, ty)])
    }

    /// `return ...`
    fn give(&mut self, w: &mut Walk<'gc>, vals: Vec<V<'gc>>, out: &mut String) -> Res<()> {
        if vals.is_empty() || matches!(vals[..], [V::Nil(None)]) {
            return fail(NO_RETURN);
        }
        let mut xs = vals.iter().map(|v| self.x(v)).collect::<Res<Vec<_>>>()?;
        if let Some(want) = self.opts.returns.filter(|_| w.entry) {
            let e = match (want, &xs[..]) {
                (_, [(e, t)]) if *t == want => e.clone(),
                (Ty::Vec(_), [(e, Ty::Num)]) => format!("{}({e})", want.wgsl()),
                (Ty::Vec(n), [(e, Ty::Vec(m))]) if *m > n => format!("{e}.{}", &"xyzw"[..n as usize]),
                (Ty::Vec(n), xs) if xs.len() == n as usize && xs.iter().all(|x| x.1 == Ty::Num) => {
                    let es: Vec<_> = xs.iter().map(|x| x.0.as_str()).collect();
                    format!("{}({})", want.wgsl(), es.join(", "))
                }
                (_, xs) => {
                    let got: Vec<_> = xs.iter().map(|x| x.1.lua()).collect();
                    return fail(format!("it returns {}, not {}", got.join(", "), want.lua()));
                }
            };
            xs = vec![(e, want)];
        }
        let tys: Vec<Ty> = xs.iter().map(|x| x.1).collect();
        if let Some(was) = w.returns.as_ref().filter(|r| **r != tys) {
            let say = |t: &[Ty]| t.iter().map(|t| t.lua()).collect::<Vec<_>>().join(", ");
            return fail(format!("it returns {} in one place and {} in another", say(was), say(&tys)));
        }
        let es: Vec<_> = xs.into_iter().map(|x| x.0).collect();
        if es.len() == 1 {
            out.push_str(&format!("return {};\n", es[0]));
        } else {
            if !self.structs.contains(&tys) {
                self.structs.push(tys.clone());
            }
            out.push_str(&format!("return {}({});\n", struct_name(&tys), es.join(", ")));
        }
        w.returns = Some(tys);
        Ok(())
    }
}

/// What goes from a call to the function it calls.
#[derive(Default)]
struct Crossing {
    params: Vec<String>,
    args: Vec<String>,
    /// The code and the types: a function is written once for each.
    key: String,
}

/// What a body's local hands to the condition of its `repeat`.
fn carries(w: &Walk<'_>, s: &Slot<'_>) -> Option<(String, Ty)> {
    match (&s.v, s.var) {
        (_, Some(k)) if s.set => Some((w.vars[k].name.clone(), w.vars[k].ty?)),
        (_, Some(_)) => None,
        (V::X(e, t), None) => Some((e.clone(), *t)),
        (V::Lit(n), None) => Some((num(*n).ok()?, Ty::Num)),
        _ => None,
    }
}
