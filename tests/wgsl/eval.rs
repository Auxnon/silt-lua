//! Just enough of a WGSL interpreter to run what silt writes: naga parses and
//! validates it, and this walks naga's module. In f32, like a GPU.
use std::collections::HashMap;

use naga::{
    BinaryOperator as Bin, Block, Expression as Ex, Function, Handle, Literal, MathFunction as M,
    Module, RelationalFunction, ScalarKind, Statement as St, TypeInner, UnaryOperator,
};

#[derive(Clone, Debug, PartialEq)]
pub enum T {
    F(f32),
    I(i32),
    U(u32),
    B(bool),
    /// A vector, a struct or an array.
    L(Vec<T>),
    /// A variable (of the module if true) and the way to a part of it.
    P(bool, usize, Vec<usize>),
}

impl T {
    pub fn floats(&self) -> Vec<f32> {
        match self {
            T::F(f) => vec![*f],
            T::B(b) => vec![*b as u8 as f32],
            T::L(l) => l.iter().flat_map(|t| t.floats()).collect(),
            t => panic!("not a result: {t:?}"),
        }
    }
    fn f(&self) -> f32 {
        match self {
            T::F(f) => *f,
            t => panic!("not a float: {t:?}"),
        }
    }
    fn list(&self) -> &[T] {
        match self {
            T::L(l) => l,
            t => panic!("not a list: {t:?}"),
        }
    }
    fn index(&self) -> usize {
        match self {
            T::I(i) => *i as usize,
            T::U(i) => *i as usize,
            t => panic!("not an index: {t:?}"),
        }
    }
}

enum Flow {
    On,
    Break,
    Continue,
    Return(Option<T>),
}

pub struct Shader {
    module: Module,
    globals: Vec<T>,
}

struct Frame<'a> {
    f: &'a Function,
    args: Vec<T>,
    locals: Vec<T>,
    done: HashMap<Handle<Ex>, T>,
}

impl Shader {
    /// Parse and validate; `uniform` is what the module's first variable holds.
    pub fn new(wgsl: &str, uniform: T) -> Shader {
        let module = naga::front::wgsl::parse_str(wgsl)
            .unwrap_or_else(|e| panic!("{}\n{wgsl}", e.emit_to_string(wgsl)));
        naga::valid::Validator::new(Default::default(), naga::valid::Capabilities::empty())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{e:?}\n{wgsl}"));
        Shader { module, globals: vec![uniform] }
    }

    pub fn run(&mut self, name: &str, args: Vec<T>) -> T {
        let module = std::mem::take(&mut self.module);
        let f = module.functions.iter().find(|f| f.1.name.as_deref() == Some(name)).unwrap().1;
        let r = self.call(&module, f, args).unwrap();
        self.module = module;
        r
    }

    fn zero(m: &Module, ty: Handle<naga::Type>) -> T {
        let scalar = |k: ScalarKind| match k {
            ScalarKind::Float => T::F(0.),
            ScalarKind::Sint => T::I(0),
            ScalarKind::Uint => T::U(0),
            ScalarKind::Bool => T::B(false),
            k => panic!("{k:?}"),
        };
        match &m.types[ty].inner {
            TypeInner::Scalar(s) => scalar(s.kind),
            TypeInner::Vector { size, scalar: s } => T::L(vec![scalar(s.kind); *size as usize]),
            TypeInner::Struct { members, .. } => {
                T::L(members.iter().map(|x| Self::zero(m, x.ty)).collect())
            }
            t => panic!("{t:?}"),
        }
    }

    fn call(&mut self, m: &Module, f: &Function, args: Vec<T>) -> Option<T> {
        let mut fr = Frame { f, args, locals: vec![], done: HashMap::new() };
        for (_, l) in f.local_variables.iter() {
            let v = match l.init {
                Some(e) => self.value(m, &mut fr, e),
                None => Self::zero(m, l.ty),
            };
            fr.locals.push(v);
        }
        match self.block(m, &mut fr, &f.body) {
            Flow::Return(v) => v,
            _ => None,
        }
    }

    fn block(&mut self, m: &Module, fr: &mut Frame, b: &Block) -> Flow {
        for s in b.iter() {
            let flow = match s {
                St::Emit(range) => {
                    for e in range.clone() {
                        let v = self.work_out(m, fr, e);
                        fr.done.insert(e, v);
                    }
                    Flow::On
                }
                St::Block(b) => self.block(m, fr, b),
                St::If { condition, accept, reject } => {
                    let c = self.value(m, fr, *condition) == T::B(true);
                    self.block(m, fr, if c { accept } else { reject })
                }
                St::Loop { body, continuing, break_if } => loop {
                    match self.block(m, fr, body) {
                        Flow::Break => break Flow::On,
                        Flow::Return(v) => break Flow::Return(v),
                        _ => {}
                    }
                    self.block(m, fr, continuing);
                    if break_if.is_some_and(|c| self.value(m, fr, c) == T::B(true)) {
                        break Flow::On;
                    }
                },
                St::Break => Flow::Break,
                St::Continue => Flow::Continue,
                St::Return { value } => Flow::Return(value.map(|v| self.value(m, fr, v))),
                St::Store { pointer, value } => {
                    let v = self.value(m, fr, *value);
                    let T::P(global, i, way) = self.value(m, fr, *pointer) else { panic!() };
                    let mut to = if global { &mut self.globals[i] } else { &mut fr.locals[i] };
                    for i in way {
                        let T::L(l) = to else { panic!() };
                        to = &mut l[i];
                    }
                    *to = v;
                    Flow::On
                }
                St::Call { function, arguments, result } => {
                    let args = arguments.iter().map(|a| self.value(m, fr, *a)).collect();
                    let v = self.call(m, &m.functions[*function], args);
                    if let Some(r) = result {
                        fr.done.insert(*r, v.unwrap());
                    }
                    Flow::On
                }
                s => panic!("{s:?}"),
            };
            if !matches!(flow, Flow::On) {
                return flow;
            }
        }
        Flow::On
    }

    fn value(&mut self, m: &Module, fr: &mut Frame, e: Handle<Ex>) -> T {
        match fr.done.get(&e) {
            Some(v) => v.clone(),
            None => self.work_out(m, fr, e),
        }
    }

    fn work_out(&mut self, m: &Module, fr: &mut Frame, e: Handle<Ex>) -> T {
        let f = fr.f;
        macro_rules! v {
            ($e:expr) => {
                self.value(m, fr, $e)
            };
        }
        match &f.expressions[e] {
            Ex::Literal(l) => match l {
                Literal::F32(f) => T::F(*f),
                Literal::I32(i) => T::I(*i),
                Literal::U32(i) => T::U(*i),
                Literal::Bool(b) => T::B(*b),
                l => panic!("{l:?}"),
            },
            Ex::ZeroValue(t) => Self::zero(m, *t),
            Ex::Compose { ty, components } => {
                let parts: Vec<T> = components.iter().map(|c| v!(*c)).collect();
                match &m.types[*ty].inner {
                    // a vector can be made of shorter ones
                    TypeInner::Vector { .. } => T::L(
                        parts
                            .into_iter()
                            .flat_map(|p| if let T::L(l) = p { l } else { vec![p] })
                            .collect(),
                    ),
                    _ => T::L(parts),
                }
            }
            Ex::Access { base, index } => {
                let i = v!(*index).index();
                Self::part(v!(*base), i)
            }
            Ex::AccessIndex { base, index } => Self::part(v!(*base), *index as usize),
            Ex::Splat { size, value } => T::L(vec![v!(*value); *size as usize]),
            Ex::Swizzle { size, vector, pattern } => {
                let v = v!(*vector);
                T::L(pattern[..*size as usize].iter().map(|c| v.list()[*c as usize].clone()).collect())
            }
            Ex::FunctionArgument(i) => fr.args[*i as usize].clone(),
            Ex::GlobalVariable(g) => T::P(true, g.index(), vec![]),
            Ex::LocalVariable(l) => T::P(false, l.index(), vec![]),
            Ex::Load { pointer } => {
                let T::P(global, i, way) = v!(*pointer) else { panic!() };
                let from = if global { &self.globals[i] } else { &fr.locals[i] };
                way.iter().fold(from, |v, i| &v.list()[*i]).clone()
            }
            Ex::Unary { op, expr } => each(&v!(*expr), &|x| match (op, x) {
                (UnaryOperator::Negate, T::F(x)) => T::F(-x),
                (UnaryOperator::Negate, T::I(x)) => T::I(-x),
                (UnaryOperator::LogicalNot, T::B(x)) => T::B(!x),
                (UnaryOperator::BitwiseNot, T::I(x)) => T::I(!x),
                x => panic!("{x:?}"),
            }),
            Ex::Binary { op, left, right } => both(&v!(*left), &v!(*right), &|a, b| binary(*op, a, b)),
            Ex::Select { condition, accept, reject } => {
                let (c, a, r) = (v!(*condition), v!(*accept), v!(*reject));
                match c {
                    T::B(c) => if c { a } else { r },
                    _ => panic!(),
                }
            }
            Ex::Relational { fun: RelationalFunction::All, argument } => {
                T::B(v!(*argument).list().iter().all(|b| *b == T::B(true)))
            }
            Ex::As { expr, convert: None, .. } => T::U(v!(*expr).f().to_bits()),
            Ex::As { expr, kind, .. } => each(&v!(*expr), &|x| {
                let n = match x {
                    T::F(x) => *x as f64,
                    T::I(x) => *x as f64,
                    T::U(x) => *x as f64,
                    x => panic!("{x:?}"),
                };
                match kind {
                    ScalarKind::Float => T::F(n as f32),
                    ScalarKind::Sint => T::I(n as i32),
                    ScalarKind::Uint => T::U(n as u32),
                    k => panic!("{k:?}"),
                }
            }),
            Ex::Math { fun, arg, arg1, arg2, .. } => {
                let a = v!(*arg);
                let b = arg1.map(|e| v!(e));
                let c = arg2.map(|e| v!(e));
                math(*fun, a, b, c)
            }
            e => panic!("{e:?}"),
        }
    }

    fn part(v: T, i: usize) -> T {
        match v {
            T::P(g, n, mut way) => {
                way.push(i);
                T::P(g, n, way)
            }
            T::L(l) => l[i].clone(),
            v => panic!("{v:?}"),
        }
    }
}

fn each(a: &T, f: &dyn Fn(&T) -> T) -> T {
    match a {
        T::L(l) => T::L(l.iter().map(f).collect()),
        a => f(a),
    }
}

fn both(a: &T, b: &T, f: &dyn Fn(&T, &T) -> T) -> T {
    match (a, b) {
        (T::L(a), T::L(b)) => T::L(a.iter().zip(b).map(|(a, b)| f(a, b)).collect()),
        (T::L(a), b) => T::L(a.iter().map(|a| f(a, b)).collect()),
        (a, T::L(b)) => T::L(b.iter().map(|b| f(a, b)).collect()),
        (a, b) => f(a, b),
    }
}

fn binary(op: Bin, a: &T, b: &T) -> T {
    match (op, a, b) {
        (Bin::Add, T::F(a), T::F(b)) => T::F(a + b),
        (Bin::Subtract, T::F(a), T::F(b)) => T::F(a - b),
        (Bin::Multiply, T::F(a), T::F(b)) => T::F(a * b),
        (Bin::Divide, T::F(a), T::F(b)) => T::F(a / b),
        (Bin::Modulo, T::F(a), T::F(b)) => T::F(a % b),
        (Bin::Add, T::I(a), T::I(b)) => T::I(a + b),
        (Bin::And, T::I(a), T::I(b)) => T::I(a & b),
        (Bin::And, T::U(a), T::U(b)) => T::U(a & b),
        (Bin::InclusiveOr, T::I(a), T::I(b)) => T::I(a | b),
        (Bin::ExclusiveOr, T::I(a), T::I(b)) => T::I(a ^ b),
        (Bin::ShiftLeft, T::I(a), T::U(b)) => T::I(a << b),
        (Bin::ShiftRight, T::I(a), T::U(b)) => T::I(a >> b),
        (Bin::ShiftRight, T::U(a), T::U(b)) => T::U(a >> b),
        (Bin::LogicalAnd, T::B(a), T::B(b)) => T::B(*a && *b),
        (Bin::LogicalOr, T::B(a), T::B(b)) => T::B(*a || *b),
        (Bin::Equal, a, b) => T::B(a == b),
        (Bin::NotEqual, a, b) => T::B(a != b),
        (op, a, b) => {
            let o = match (a, b) {
                (T::F(a), T::F(b)) => a.partial_cmp(b),
                (T::I(a), T::I(b)) => a.partial_cmp(b),
                x => panic!("{op:?} {x:?}"),
            };
            T::B(match op {
                Bin::Less => o.is_some_and(|o| o.is_lt()),
                Bin::LessEqual => o.is_some_and(|o| o.is_le()),
                Bin::Greater => o.is_some_and(|o| o.is_gt()),
                Bin::GreaterEqual => o.is_some_and(|o| o.is_ge()),
                op => panic!("{op:?}"),
            })
        }
    }
}

fn math(fun: M, a: T, b: Option<T>, c: Option<T>) -> T {
    let one = |f: fn(f32) -> f32| each(&a, &|x| T::F(f(x.f())));
    let two = |f: fn(f32, f32) -> f32| both(&a, b.as_ref().unwrap(), &|x, y| T::F(f(x.f(), y.f())));
    let dot = |a: &T, b: &T| -> f32 {
        a.list().iter().zip(b.list()).map(|(a, b)| a.f() * b.f()).sum()
    };
    match fun {
        M::Abs => one(f32::abs),
        M::Floor => one(f32::floor),
        M::Ceil => one(f32::ceil),
        M::Trunc => one(f32::trunc),
        M::Sin => one(f32::sin),
        M::Cos => one(f32::cos),
        M::Tan => one(f32::tan),
        M::Asin => one(f32::asin),
        M::Acos => one(f32::acos),
        M::Atan => one(f32::atan),
        M::Sqrt => one(f32::sqrt),
        M::Exp => one(f32::exp),
        M::Log => one(f32::ln),
        M::Atan2 => two(f32::atan2),
        M::Min => two(f32::min),
        M::Max => two(f32::max),
        // what WGSL promises: nothing for a negative base
        M::Pow => two(|a, b| if a < 0. { f32::NAN } else { a.powf(b) }),
        M::Clamp => T::F(a.f().max(b.unwrap().f()).min(c.unwrap().f())),
        M::Dot => T::F(dot(&a, b.as_ref().unwrap())),
        M::Length => T::F(dot(&a, &a).sqrt()),
        M::Distance => {
            let d = both(&a, b.as_ref().unwrap(), &|x, y| T::F(x.f() - y.f()));
            T::F(dot(&d, &d).sqrt())
        }
        M::Reflect => {
            let n = b.unwrap();
            let k = 2. * dot(&a, &n);
            both(&a, &n, &|v, n| T::F(v.f() - k * n.f()))
        }
        M::Cross => {
            let (a, b) = (a.floats(), b.unwrap().floats());
            let at = |i: usize, j: usize| T::F(a[i] * b[j] - a[j] * b[i]);
            T::L(vec![at(1, 2), at(2, 0), at(0, 1)])
        }
        f => panic!("{f:?}"),
    }
}
