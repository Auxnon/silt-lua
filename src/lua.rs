use std::{borrow::BorrowMut, cell::RefCell, mem::take, rc::Rc};

use colored::Colorize;
use gc_arena::{lock::RefLock, Arena, Collect, Gc, Mutation, Rootable};

use crate::{
    lstr::LuaStr,
    code::OpCode,
    compiler::Compiler,
    error::{ErrorOut, ErrorTuple, SiltError, ValueTypes},
    function::{
        CallFrame, Closure, FunctionObject, NativeFunctionRaw, NativeReturn, UpValue, WrappedFn,
    },
    prelude::UserData,
    table::{ExTable, Table},
    userdata::{InnerResult, MetaMethod, UserDataRegistry, UserDataWrapper, WeakWrapper},
    value::{ExVal, FromLuaMulti, ToLuaMulti, Value},
};

/** Convert Integer to Float, lossy for now */
macro_rules! int2f {
    ($left:ident) => {
        $left as f64
    };
}

macro_rules! devout {
    ($($arg:tt)*) => {
        #[cfg(feature = "dev-out")]
        println!($($arg)*);
    }

}

/// What `fuse_operand!` could do with the instruction after a push.
enum Fused<'gc> {
    Arith(Value<'gc>),
    Cmp(bool),
    No,
}

impl<'gc> Fused<'gc> {
    fn cmp(b: Option<bool>) -> Self {
        b.map_or(Fused::No, Fused::Cmp)
    }
}

macro_rules! bubble {
    ($arg:expr) => {
        match $arg {
            Ok(o) => o,
            Err(e) => break Err(e),
        }
    };
}

macro_rules! str_op_str{
    ($left:ident $op:tt $right:ident $enu:ident )=>{
        ({
            let mut out=Value::Nil;
            if let Ok(n1) = $left.parse::<i64>() {
                if let Ok(n2) = $right.parse::<i64>() {
                    out=Value::Integer(n1 $op n2)
                }else if let Ok(n2) = $right.parse::<f64>() {
                    out=Value::Number(int2f!(n1) $op n2)
                }
            }else if let Ok(n1) = $left.parse::<f64>() {
                if let Ok(n2) = $right.parse::<f64>() {
                    out=(Value::Number(n1 $op n2));
                }
            }

            if out==Value::Nil{
                break Err(SiltError::ExpOpValueWithValue(
                ValueTypes::String,
                MetaMethod::$enu,
                ValueTypes::String,
                ));
            }
            out
        })
    }
}

macro_rules! str_op_int{
    ($left:ident $op:tt $right:ident $enu:ident)=>{
        {
            if let Ok(n1) = $left.parse::<i64>() {
                    Value::Integer(n1 $op $right)
            }
            else if let Ok(n1) = $left.parse::<f64>() {
                    Value::Number(n1 $op int2f!($right))
            }else{
            break Err(SiltError::ExpOpValueWithValue(
                ValueTypes::String,
                MetaMethod::$enu,
                ValueTypes::Integer,
            ));
            }
        }
    }
}

macro_rules! int_op_str{
    ($left:ident $op:tt $right:ident  $enu:ident)=>{
        {
            if let Ok(n1) = $right.parse::<i64>() {
                    Value::Integer($left $op n1)

            }else if let Ok(n1) = $right.parse::<f64>() {
                    Value::Number(int2f!($left) $op n1)
            }else {
            break Err(SiltError::ExpOpValueWithValue(
                ValueTypes::Integer,
                MetaMethod::$enu,
                ValueTypes::String,
            ));
            }
        }
    }
}

// macro_rules! op_error {
//     ($left:ident $op:ident $right:ident ) => {{
//         return Err(SiltError::ExpOpValueWithValue(
//             $left,
//             MetaMethod::$op,
//             $right,
//         ));
//     }};
// }

macro_rules! str_op_num{
    ($left:ident $op:tt $right:ident $enu:ident)=>{
        if let Ok(n1) = $left.parse::<f64>() {
            Value::Number(n1 $op $right)
        }else {
            break Err(SiltError::ExpOpValueWithValue(
                ValueTypes::String,
                MetaMethod::$enu,
                ValueTypes::String,
            ))
        }
    }
}

macro_rules! num_op_str{
    ($left:ident $op:tt $right:ident $enu:ident)=>{
        if let Ok(n1) = $right.parse::<f64>() {
            Value::Number($left $op n1)
        }else{
            break Err(SiltError::ExpOpValueWithValue(
                ValueTypes::Number,
                MetaMethod::$enu,
                ValueTypes::String,
            ))
        }
    }
}

/// Field/method name for a userdata access. Keys are almost always string
/// constants, so borrow those; only non-string keys allocate.
#[inline]
fn field_key<'a>(key: &'a Value<'_>) -> std::borrow::Cow<'a, str> {
    match key {
        Value::String(s) => std::borrow::Cow::Borrowed(s.as_str()),
        other => std::borrow::Cow::Owned(other.pure_string()),
    }
}

/// Out of line so the dispatch loop doesn't carry the formatting.
#[cold]
#[inline(never)]
fn too_many_arguments(n: usize) -> SiltError {
    SiltError::Custom(format!("too many arguments to a call ({n}; at most 255)"))
}

/// Whether a value is a vector, which indexes like a read-only record.
#[inline]
fn is_vector(v: &Value<'_>) -> bool {
    #[cfg(feature = "vector")]
    if let Value::Vec2(_) | Value::Vec3(_) | Value::Vec4(_) | Value::Quat(_) = v {
        return true;
    }
    let _ = v;
    false
}

/// A vector's `.x/.y/.z/.w` as a number. Only called on vectors (`is_vector`).
/// Every component name is one byte, so the key is checked by length and byte
/// rather than matched against each name as a string.
fn vector_field<'gc>(v: &Value<'gc>, key: &Value<'gc>) -> Result<Value<'gc>, SiltError> {
    #[cfg(feature = "vector")]
    if let Value::String(s) = key {
        if let &[b] = s.as_str().as_bytes() {
            let c = match (v, b) {
                (Value::Vec2(v), b'x') => Some(v.0.x),
                (Value::Vec2(v), b'y') => Some(v.0.y),
                (Value::Vec3(v), b'x') => Some(v.0.x),
                (Value::Vec3(v), b'y') => Some(v.0.y),
                (Value::Vec3(v), b'z') => Some(v.0.z),
                (Value::Vec4(v), b'x') => Some(v.0.x),
                (Value::Vec4(v), b'y') => Some(v.0.y),
                (Value::Vec4(v), b'z') => Some(v.0.z),
                (Value::Vec4(v), b'w') => Some(v.0.w),
                _ => None,
            };
            if let Some(c) = c {
                return Ok(Value::Number(c as f64));
            }
        }
    }
    vector_field_rest(v, key)
}

/// `vector_field` past the vec2/3/4 components: a quat's, or the error. Out of
/// line so `vector_field` stays small enough to inline into the dispatch loop.
#[cold]
#[inline(never)]
fn vector_field_rest<'gc>(v: &Value<'gc>, key: &Value<'gc>) -> Result<Value<'gc>, SiltError> {
    #[cfg(feature = "vector")]
    if let Value::Quat(q) = v {
        if let Some(c) = quat_field(q, key) {
            return Ok(c);
        }
    }
    Err(not_a_vector_field(v, key))
}

/// The `__call` handler of a table's metatable, if it has a callable one.
fn call_handler<'gc>(v: &Value<'gc>) -> Option<Value<'gc>> {
    let Value::Table(t) = v else { return None };
    let Value::Table(meta) = t.borrow().get_metatable() else { return None };
    let h = meta.borrow().get_str("__call").copied()?;
    matches!(h, Value::Closure(_) | Value::NativeFunction(_)).then_some(h)
}

/// A quat's `.x/.y/.z/.w` (see `vector_field_rest`).
#[cfg(feature = "vector")]
fn quat_field<'gc>(q: &crate::vec::Quat, key: &Value<'gc>) -> Option<Value<'gc>> {
    let Value::String(s) = key else { return None };
    let c = match s.as_str().as_bytes() {
        b"x" => q.0.x,
        b"y" => q.0.y,
        b"z" => q.0.z,
        b"w" => q.0.w,
        _ => return None,
    };
    Some(Value::Number(c as f64))
}

/// `q * q` (Hamilton product) and `q * vec3` (rotation); any other operator or
/// operand with a quat on the left is an error.
#[cfg(feature = "vector")]
#[inline(never)]
fn quat_op<'gc>(op: MetaMethod, q: crate::vec::Quat, r: Value<'gc>) -> Result<Value<'gc>, SiltError> {
    match (op, r) {
        (MetaMethod::Mul, Value::Quat(r)) => Ok(Value::Quat(q * r)),
        (MetaMethod::Mul, Value::Vec3(v)) => Ok(Value::Vec3(q * v)),
        (op, other) => Err(SiltError::ExpOpValueWithValue(ValueTypes::Quat, op, other.to_error())),
    }
}

#[cold]
#[inline(never)]
fn not_a_vector_field(v: &Value<'_>, key: &Value<'_>) -> SiltError {
    SiltError::Custom(format!("'{}' is not a field of {}", field_key(key), v.type_name()))
}

/// Vectors are values: `t.n.x = 9` can't change the vector `t.n` holds in place.
fn vector_read_only(v: &Value<'_>, key: &Value<'_>) -> SiltError {
    let ty = v.type_name();
    SiltError::Custom(format!(
        "{ty} fields are read-only: cannot set '{}', assign a new {ty} instead",
        field_key(key)
    ))
}

/// Coerce a value to an integer for bitwise ops, per Lua: integers pass through,
/// floats with an exact integer value convert, everything else has "no integer
/// representation" and is rejected by the caller.
fn bit_int(v: &Value<'_>) -> Option<i64> {
    match v {
        Value::Integer(i) => Some(*i),
        Value::Number(f) => {
            if f.fract() == 0.0 && *f >= i64::MIN as f64 && *f <= i64::MAX as f64 {
                Some(*f as i64)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Lua logical left shift on 64 bits: shifts >= 64 give 0, negative counts shift
/// the other direction.
fn lua_shl(a: i64, b: i64) -> i64 {
    if b <= -64 || b >= 64 {
        0
    } else if b >= 0 {
        ((a as u64).wrapping_shl(b as u32)) as i64
    } else {
        ((a as u64).wrapping_shr((-b) as u32)) as i64
    }
}

/// Lua logical right shift (mirror of `lua_shl`).
fn lua_shr(a: i64, b: i64) -> i64 {
    if b <= -64 || b >= 64 {
        0
    } else if b >= 0 {
        ((a as u64).wrapping_shr(b as u32)) as i64
    } else {
        ((a as u64).wrapping_shl((-b) as u32)) as i64
    }
}

/// `l op r` for two number Values (Integer stays Integer, any float makes Number).
macro_rules! num_arith {
    ($l:expr, $r:expr, $op:tt) => {
        match ($l, $r) {
            (Value::Integer(l), Value::Integer(r)) => Value::Integer(*l $op *r),
            (Value::Integer(l), Value::Number(r)) => Value::Number(*l as f64 $op *r),
            (Value::Number(l), Value::Integer(r)) => Value::Number(*l $op *r as f64),
            (Value::Number(l), Value::Number(r)) => Value::Number(*l $op *r),
            _ => unreachable!(),
        }
    };
}

/// `l op r` for two number Values; `None` for a mixed integer/float pair unless
/// `$mixed` (equality leaves those to the general handler).
macro_rules! num_cmp {
    ($l:expr, $r:expr, $op:tt, $mixed:expr) => {
        match ($l, $r) {
            (Value::Integer(l), Value::Integer(r)) => Some(l $op r),
            (Value::Number(l), Value::Number(r)) => Some(l $op r),
            (Value::Integer(l), Value::Number(r)) if $mixed => Some((*l as f64) $op *r),
            (Value::Number(l), Value::Integer(r)) if $mixed => Some(*l $op (*r as f64)),
            _ => None,
        }
    };
}

/// Fused `x op r`: when the instruction after a push of `$r` (a constant or a
/// local) is ADD/SUB/MULTIPLY or a comparison and both `$r` and the number `x`
/// on top are numbers, run the op now: `n - 1`, `i < 1000000`, `sum + i` take
/// one dispatch instead of push, op (and push, pop for a compare's branch).
/// Otherwise falls through, leaving the caller to push `$r` as usual.
///
/// Measured alternatives that lost: moving the work out of line (a call per
/// fusion cost more than it saved), and also storing straight into a following
/// SET_LOCAL (a big win for `while` loops, but the larger dispatch loop slowed
/// unrelated handlers by up to ~25%).
macro_rules! fuse_operand {
    ($lua:ident, $code:ident, $ip:ident, $r:expr) => {{
        let top = $lua.stack_count;
        // cheapest test first: most pushes are not followed by an operator
        let next = &$code[$ip + 1];
        let fused = if top == 0 || !next.fuses() {
            Fused::No
        } else {
            let r: &Value = $r;
            let l = &$lua.stack[top - 1];
            if matches!(r, Value::Integer(_) | Value::Number(_))
                && matches!(l, Value::Integer(_) | Value::Number(_))
            {
                match next {
                    OpCode::ADD => Fused::Arith(num_arith!(l, r, +)),
                    OpCode::SUB => Fused::Arith(num_arith!(l, r, -)),
                    OpCode::MULTIPLY => Fused::Arith(num_arith!(l, r, *)),
                    OpCode::EQUAL => Fused::cmp(num_cmp!(l, r, ==, false)),
                    OpCode::NOT_EQUAL => Fused::cmp(num_cmp!(l, r, !=, false)),
                    OpCode::LESS => Fused::cmp(num_cmp!(l, r, <, true)),
                    OpCode::LESS_EQUAL => Fused::cmp(num_cmp!(l, r, <=, true)),
                    OpCode::GREATER => Fused::cmp(num_cmp!(l, r, >, true)),
                    OpCode::GREATER_EQUAL => Fused::cmp(num_cmp!(l, r, >=, true)),
                    _ => Fused::No,
                }
            } else {
                Fused::No
            }
        };
        match fused {
            // arithmetic: the result replaces x in place
            Fused::Arith(res) => {
                $lua.stack[top - 1] = res;
                $ip += 2;
                continue;
            }
            Fused::Cmp(b) => {
                $lua.stack_count = top - 1;
                $ip += 2;
                branch_on!($lua, $code, $ip, b);
                continue;
            }
            Fused::No => {}
        }
    }};
}

/// Fast path for a comparison of two numbers: compare in place and, when the
/// next instruction is the `POP_AND_GOTO_IF_FALSE` an `if`/`while` emits, take
/// the branch directly instead of pushing a Bool for it to pop. Anything else
/// (strings, metamethods, errors) falls through to the general handler.
/// `$mixed`: also handle integer-vs-float operands.
macro_rules! compare_fast {
    ($lua:ident, $code:ident, $ip:ident, $op:tt, $mixed:expr) => {{
        let top = $lua.stack_count;
        if let Some(b) = num_cmp!(&$lua.stack[top - 2], &$lua.stack[top - 1], $op, $mixed) {
            // both operands are numbers: nothing to drop in their slots
            $lua.stack_count = top - 2;
            $ip += 1;
            branch_on!($lua, $code, $ip, b);
            continue;
        }
    }};
}

/// With ip on the instruction after a comparison that produced `$b`: take the
/// `POP_AND_GOTO_IF_FALSE` there directly, or else push the Bool. Leaves ip on
/// the next instruction to run (the caller `continue`s past the loop's iterate).
macro_rules! branch_on {
    ($lua:ident, $code:ident, $ip:ident, $b:expr) => {
        if let OpCode::POP_AND_GOTO_IF_FALSE(offset) = $code[$ip] {
            if !$b {
                $ip += offset as usize;
            }
            $ip += 1;
        } else {
            $lua.push(Value::Bool($b));
        }
    };
}

macro_rules! binary_op_push {
    ($src:ident, $ep:ident, $frame:ident, $frames:ident, $frame_count:ident, $code:ident, $ip:ident, $op:tt, $opp:tt) => {{
        #[cfg(feature = "dev-out")]
        $src.body.chunk.print_constants();
        // Fast path: number op number writes the result over the left operand
        // in place (no pop/pop/push). Everything else (strings, vectors,
        // metamethods, errors) takes the general path below.
        let top = $src.stack_count;
        let fast = match (&$src.stack[top - 2], &$src.stack[top - 1]) {
            (Value::Integer(l), Value::Integer(r)) => Some(Value::Integer(*l $op *r)),
            (Value::Number(l), Value::Number(r)) => Some(Value::Number(*l $op *r)),
            (Value::Integer(l), Value::Number(r)) => Some(Value::Number(*l as f64 $op *r)),
            (Value::Number(l), Value::Integer(r)) => Some(Value::Number(*l $op *r as f64)),
            _ => None,
        };
        if let Some(res) = fast {
            // the right operand was a number: nothing to drop in its slot
            $src.stack_count = top - 1;
            $src.stack[top - 2] = res;
        } else {
            let r = $src.pop();
            let l = $src.pop();
            let res = binary_op!($src, $ep, $frame, $frames, $frame_count, $code, $ip, l, $op, r, $opp);
            $src.push(res);
        }
    }};
}

macro_rules! binary_op  {
    ($lua:ident, $ep:ident, $frame:ident, $frames:ident, $frame_count:ident, $code:ident, $ip:ident, $l:ident, $op:tt, $r:ident, $opp:tt) => {
        match ($l, $r) {
            (Value::Number(left), Value::Number(right)) => (Value::Number(left $op right)),
            (Value::Integer(left), Value::Integer(right)) => (Value::Integer(left $op right)),
            (Value::Number(left), Value::Integer(right)) => (Value::Number(left $op right as f64)),
            (Value::Integer(left), Value::Number(right)) =>(Value::Number(left as f64 $op right)),
            (Value::String(left), Value::String(right)) => str_op_str!(left $op right $opp),
            (Value::String(left), Value::Integer(right)) => str_op_int!(left $op right $opp),
            (Value::Integer(left), Value::String(right)) => int_op_str!(left $op right $opp),
            (Value::String(left), Value::Number(right)) => str_op_num!(left $op right $opp),
            (Value::Number(left), Value::String(right)) => num_op_str!(left $op right $opp),
            // Component-wise vector arithmetic and scalar broadcast (`+`/`-`/`*`).
            #[cfg(feature = "vector")]
            (Value::Vec2(l), Value::Vec2(r)) => Value::Vec2(l $op r),
            #[cfg(feature = "vector")]
            (Value::Vec3(l), Value::Vec3(r)) => Value::Vec3(l $op r),
            #[cfg(feature = "vector")]
            (Value::Vec4(l), Value::Vec4(r)) => Value::Vec4(l $op r),
            #[cfg(feature = "vector")]
            (Value::Number(l), Value::Vec2(r)) => Value::Vec2((l as f32) $op r),
            #[cfg(feature = "vector")]
            (Value::Number(l), Value::Vec3(r)) => Value::Vec3((l as f32) $op r),
            #[cfg(feature = "vector")]
            (Value::Number(l), Value::Vec4(r)) => Value::Vec4((l as f32) $op r),
            #[cfg(feature = "vector")]
            (Value::Integer(l), Value::Vec2(r)) => Value::Vec2((l as f32) $op r),
            #[cfg(feature = "vector")]
            (Value::Integer(l), Value::Vec3(r)) => Value::Vec3((l as f32) $op r),
            #[cfg(feature = "vector")]
            (Value::Integer(l), Value::Vec4(r)) => Value::Vec4((l as f32) $op r),
            #[cfg(feature = "vector")]
            (Value::Vec2(l), Value::Number(r)) => Value::Vec2(l $op (r as f32)),
            #[cfg(feature = "vector")]
            (Value::Vec3(l), Value::Number(r)) => Value::Vec3(l $op (r as f32)),
            #[cfg(feature = "vector")]
            (Value::Vec4(l), Value::Number(r)) => Value::Vec4(l $op (r as f32)),
            #[cfg(feature = "vector")]
            (Value::Vec2(l), Value::Integer(r)) => Value::Vec2(l $op (r as f32)),
            #[cfg(feature = "vector")]
            (Value::Vec3(l), Value::Integer(r)) => Value::Vec3(l $op (r as f32)),
            #[cfg(feature = "vector")]
            (Value::Vec4(l), Value::Integer(r)) => Value::Vec4(l $op (r as f32)),
            // Quaternions, after every number and vector case: `q * q` is the
            // Hamilton product and `q * vec3` rotates the vector; nothing else
            // takes a quat.
            #[cfg(feature = "vector")]
            (Value::Quat(q), rr) => match quat_op(MetaMethod::$opp, q, rr) {
                Ok(v) => v,
                Err(e) => break Err(e),
            },
            (Value::Table(left), rr ) => {
                table_meta_op!($lua, $ep, $frame, $frames, $frame_count, $code, $ip, left,  rr, $opp)
            },
            (Value::UserData(left), right) => {
                let er = right.to_error(); // just in case, cheap op
                match $lua.handle_userdata_binary_op($ep, left, MetaMethod::$opp, right) {
                    Ok(result) => result,
                    Err(_) => break Err(SiltError::ExpOpValueWithValue(
                        ValueTypes::UserData,
                        MetaMethod::$opp,
                        er
                    ))
                }
            },
            (ll,rr) => break Err(SiltError::ExpOpValueWithValue(ll.to_error(), MetaMethod::$opp, rr.to_error()))
        }
    };
}

#[allow(unused_macros)]
macro_rules! check_meta {
    ( $lua:ident, $i:tt, $op:expr) => {
        if let Some(table) = $lua.primative_meta_tables.get($i) {
            table.borrow()
        } else {
            $op
        }
    };
}

macro_rules! table_meta_op {
    ($lua:ident, $ep:ident, $frame:ident, $frames:ident, $frame_count:ident, $code:ident, $ip:ident, $table:ident, $right:ident, $opp:tt) => {{
        let a = $table.borrow().by_meta_method(MetaMethod::$opp);
        match a {
            Ok(f) => {
                /*
                 * we push our metamethod onto the stack followed by the Table and the operand
                 * value.
                 * Notice in a regular call our frame_top is +1 of arity and our snapshot is -1 of
                 * arity, but here we dont do that. So... this should be tested better.
                 * This feels dirty, but I wrote this very sleep deprived and it works so this is a
                 * future me problem.
                 */
                $lua.push(f);
                $lua.push(Value::Table($table));
                // $lua.push($ep,$right);
                let arity: u8 = 1;
                let val = $lua.peekn(arity);
                // println!(" we attempt to call {}", val);
                if let Value::Closure(c) = val {
                    const ARITY: usize = 2;
                    if $lua.stack_count > MAX_STACK {
                        break Err(SiltError::StackOverflow);
                    }
                    let frame_top = $lua.stack_count - ARITY;
                    let mut new_frame = CallFrame::new(c.clone(), frame_top, ARITY as u8, 0); // TODO using this opcode method means metamethods cant multireturn
                    new_frame.base = frame_top;
                    $lua.ensure_stack();
                    $frame.ip = $ip;
                    $frames.push(new_frame);
                    $frame = $frames.last_mut().unwrap();
                    $code = $frame.code();
                    $ip = $frame.ip;
                    $frame_count += 1;

                    $lua.print_stack();
                }
                // Value::Nil
                $right
            }
            Err(e) => break Err(e),
        }
    }};
}

type LuaResult = Result<ExVal, ErrorOut>;
type InnerUserData<'a> = Gc<'a, RefLock<UserDataWrapper>>;

/// Where a script called a native from; see [`VM::call_site`]. Lines and columns are
/// 1-indexed and span the whole call expression.
#[derive(Debug, Clone, PartialEq)]
pub struct CallSite {
    /// The chunk name the calling code was compiled under, if it had one.
    pub chunk: Option<std::rc::Rc<str>>,
    /// The calling function's name; `None` at a chunk's top level.
    pub function: Option<String>,
    pub line: usize,
    pub column: usize,
    pub end_line: usize,
    pub end_column: usize,
}

/// Outcome of a [`Lua::hotswap`] / [`VM::hotswap`] call.
#[cfg(feature = "hot-swap")]
#[derive(Debug, PartialEq)]
pub enum HotswapResult {
    /// Nothing runs differently: the sources are identical, or differ only in spacing,
    /// comments or line positions (moved functions still get their new lines).
    NoChange,
    /// The file's root code changed (or a changed function couldn't be swapped in
    /// place), so the new source ran again as that file's root, over the live globals.
    /// From `hotswap_functions`, nothing was run: the host decides whether to reload.
    RootChanged,
    /// One or more function bodies changed, applied *live* with no `cycle()` and all
    /// global/runtime state preserved:
    /// * **Top-level global functions** (stage 1): the live global closure is rebound to
    ///   the new code, reusing its upvalue cells — the new body runs on the next call.
    /// * **Nested / instance methods** (stage 2): the changed nested prototype's shared
    ///   `swap` cell is redirected to the new code, so every existing instance picks up the
    ///   new body on its next call while keeping its own captured state. The enclosing
    ///   (unchanged) function is left untouched.
    ///
    /// The inner `Vec<String>` contains the names of every changed function — the most
    /// specific ones (e.g. the nested method, not its wrapper) — or `"anonymous"` for
    /// unnamed functions.
    FunctionChanged(Vec<String>),
}

/// The prototype a closure of `p` runs: `p`, or the body a hot-swap redirected it to.
#[cfg(feature = "hot-swap")]
fn effective<'gc>(p: Gc<'gc, FunctionObject<'gc>>) -> Gc<'gc, FunctionObject<'gc>> {
    match p.swap.get() {
        Some(n) => n,
        None => p,
    }
}

/// The function constants of `p`, in constant order. Two prototypes with the same own
/// code (see [`same_own`]) keep their nested functions at the same constant indices,
/// which is what lets old and new pair positionally.
#[cfg(feature = "hot-swap")]
fn child_fns<'gc>(p: Gc<'gc, FunctionObject<'gc>>) -> Vec<Gc<'gc, FunctionObject<'gc>>> {
    (0..p.chunk.constants_len())
        .filter_map(|k| match p.chunk.get_constant(k as crate::code::ConstIndex) {
            Value::Function(g) => Some(*g),
            _ => None,
        })
        .collect()
}

/// Whether `a` and `b` compile to the same code of their own: instructions, header and
/// every constant but nested functions, which are only required to sit at the same
/// indices. Line information is not compared, so moving, re-indenting or commenting
/// code is no change.
#[cfg(feature = "hot-swap")]
fn same_own<'gc>(a: Gc<'gc, FunctionObject<'gc>>, b: Gc<'gc, FunctionObject<'gc>>) -> bool {
    a.chunk.code == b.chunk.code
        && a.name == b.name
        && a.arity == b.arity
        && a.is_variadic == b.is_variadic
        && a.varidic_index == b.varidic_index
        && a.upvalue_count == b.upvalue_count
        && a.chunk.constants_len() == b.chunk.constants_len()
        && (0..a.chunk.constants_len()).all(|k| {
            let k = k as crate::code::ConstIndex;
            match (a.chunk.get_constant(k), b.chunk.get_constant(k)) {
                (Value::Function(_), Value::Function(_)) => true,
                (x, y) => x == y,
            }
        })
}

/// [`same_own`] for a whole function tree; `a` may be live (redirects are followed).
#[cfg(feature = "hot-swap")]
fn same_fn<'gc>(a: Gc<'gc, FunctionObject<'gc>>, b: Gc<'gc, FunctionObject<'gc>>) -> bool {
    let a = effective(a);
    same_own(a, b) && child_fns(a).into_iter().zip(child_fns(b)).all(|(x, y)| same_fn(x, y))
}

/// Whether `a` and `b` (the same code, per [`same_fn`]) also sit on the same lines.
#[cfg(feature = "hot-swap")]
fn same_lines<'gc>(a: Gc<'gc, FunctionObject<'gc>>, b: Gc<'gc, FunctionObject<'gc>>) -> bool {
    a.start_line == b.start_line
        && a.end_line == b.end_line
        && (0..a.chunk.code.len()).all(|i| a.chunk.get_loc(i) == b.chunk.get_loc(i))
        && child_fns(a).into_iter().zip(child_fns(b)).all(|(x, y)| same_lines(x, y))
}

/// The global a root chunk binds its function constant `k` to: the
/// `DEFINE_GLOBAL`/`SET_GLOBAL` that follows `CLOSURE k` and its upvalue list.
#[cfg(feature = "hot-swap")]
fn bound_global(root: &FunctionObject, k: usize) -> Option<String> {
    use crate::code::OpCode;
    let code = &root.chunk.code;
    let at = code
        .iter()
        .position(|op| matches!(op, OpCode::CLOSURE { constant } if *constant as usize == k))?;
    let next = code[at + 1..]
        .iter()
        .find(|op| !matches!(op, OpCode::REGISTER_UPVALUE { .. }))?;
    match next {
        OpCode::DEFINE_GLOBAL { constant } | OpCode::SET_GLOBAL { constant } => {
            match root.chunk.get_constant(*constant) {
                Value::String(s) => Some(s.to_string()),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Outcome of planning a hot-swap for one function subtree.
#[cfg(feature = "hot-swap")]
enum SwapPlan<'gc> {
    /// This function's *own* code changed — the caller must treat the function
    /// itself as changed (swap its global / re-instantiate), not redirect into it.
    SelfChanged,
    /// Only nested functions changed. Each entry redirects an old (live) prototype
    /// to its newly-compiled replacement: `(old_proto, new_proto, name)`.
    Nested(Vec<(Gc<'gc, FunctionObject<'gc>>, Gc<'gc, FunctionObject<'gc>>, String)>),
}

/// For a live function `old` that differs from its recompile `new`, decide whether its
/// own code changed or only functions nested inside it did, returning the minimal set of
/// nested redirects in the second case. A parent with unchanged own code also has an
/// unchanged upvalue list for each child, so a redirected child keeps a capture layout
/// its live closures can reuse.
#[cfg(feature = "hot-swap")]
fn plan_swaps<'gc>(
    old: Gc<'gc, FunctionObject<'gc>>,
    new: Gc<'gc, FunctionObject<'gc>>,
) -> SwapPlan<'gc> {
    let old = effective(old);
    if !same_own(old, new) {
        return SwapPlan::SelfChanged;
    }
    let mut redirects = vec![];
    for (old_c, new_c) in child_fns(old).into_iter().zip(child_fns(new)) {
        if same_fn(old_c, new_c) {
            continue;
        }
        let name = || new_c.name.clone().unwrap_or_else(|| "anonymous".to_string());
        match plan_swaps(old_c, new_c) {
            SwapPlan::Nested(sub) if !sub.is_empty() => redirects.extend(sub),
            _ => redirects.push((old_c, new_c, name())),
        }
    }
    SwapPlan::Nested(redirects)
}

/// One step of applying a hot-swap.
#[cfg(feature = "hot-swap")]
enum Swap<'gc> {
    /// Point global `global`, which holds `closure`, at a closure of `new` that keeps
    /// `closure`'s upvalue cells. `changed` names it when its code changed, rather than
    /// only its lines.
    Rebind {
        global: String,
        closure: Gc<'gc, Closure<'gc>>,
        new: Gc<'gc, FunctionObject<'gc>>,
        changed: Option<String>,
    },
    /// Redirect nested prototype `old`, shared by its live closures, to `new`.
    Redirect {
        old: Gc<'gc, FunctionObject<'gc>>,
        new: Gc<'gc, FunctionObject<'gc>>,
        name: String,
    },
}

/// Weak handles to userdata created this run; no `Gc` inside, nothing to trace.
#[derive(Collect)]
#[collect(require_static)]
pub struct UDVec(pub Vec<WeakWrapper>);
/// Every global [`VM::load_standard_library`] installs (library tables included,
/// their members not). The `typing` checker uses it to know what a snippet VM —
/// a fresh `Lua::new_with_standard()` — can resolve. Keep in sync with the
/// registrations in `load_standard_library`; `std_globals_match_the_runtime` checks.
pub const STANDARD_GLOBALS: &[&str] = &[
    "clock",
    "print",
    "setmetatable",
    "getmetatable",
    "test_ent",
    "type",
    "tostring",
    "tonumber",
    "assert",
    "error",
    "pcall",
    "select",
    "rawget",
    "rawset",
    "next",
    "pairs",
    "ipairs",
    "table",
    "os",
    "math",
    "string",
    #[cfg(feature = "vector")]
    "vec",
    #[cfg(feature = "vector")]
    "vec2",
    #[cfg(feature = "vector")]
    "vec3",
    #[cfg(feature = "vector")]
    "vec4",
    #[cfg(feature = "vector")]
    "quat",
];

pub struct Lua {
    arena: Arena<Rootable![VM<'_>]>,
}

impl<'gc> Lua {
    pub fn new() -> Self {
        let arena = Arena::<Rootable![VM<'_>]>::new(|mc| {
            // Gc::new(mc, RefLock::new(FunctionObject::new(None, false)))
            // GcRefLock
            VM::new(mc)
            // Gc::new(mc, RefLock::new(Value::Nil))
            // mc.alloc_many(256)
        });

        Self { arena }
    }

    pub fn new_with_standard() -> Self {
        let arena = Arena::<Rootable![VM<'_>]>::new(|mc| {
            let mut v = VM::new(mc);
            v.load_standard_library(mc);
            v
        });

        Self { arena }
    }

    /// Run one increment of incremental garbage collection using gc-arena's default
    /// debt-based pacing. This is cheap when little has been allocated and advances /
    /// finishes the current collection cycle as allocation debt accrues. It is invoked
    /// automatically at the end of each code-executing VM cycle ([`run`](Self::run),
    /// [`cycle`](Self::cycle), [`call`](Self::call)); call it manually if you drive the
    /// VM through [`enter`](Self::enter) instead.
    pub fn collect(&mut self) {
        self.arena.collect_debt();
    }

    /// Force a full garbage-collection cycle to completion. More expensive than
    /// [`collect`](Self::collect) but reclaims *all* currently-unreachable objects.
    /// Run automatically after a [`hotswap`](Self::hotswap): a surgical swap orphans
    /// whole prototype/closure subtrees, and we can spare the cycles to reclaim them
    /// promptly rather than waiting for debt-paced collection to catch up.
    pub fn collect_full(&mut self) {
        self.arena.collect_all();
    }

    /// Carry a run started with `yieldable` set to completion: while it is paused,
    /// collect what it owes and resume it. `out` is the result once it has returned.
    fn drive(&mut self, mut out: LuaResult) -> LuaResult {
        while self.arena.mutate(|_, vm| vm.is_suspended()) {
            self.arena.collect_debt();
            out = self.arena.mutate_root(|mc, vm| vm.resume(mc));
        }
        self.arena.mutate_root(|_, vm| vm.yieldable = false);
        out
    }

    /// Total bytes currently tracked as live by the garbage collector. Useful for
    /// asserting that collection actually reclaims memory.
    pub fn allocated_bytes(&self) -> usize {
        self.arena.metrics().total_allocation()
    }

    pub fn run(&mut self, name: Option<&str>, code: &str, compiler: &mut Compiler) -> LuaResult {
        let out = self.arena.mutate_root(|mc, root| {
            match compiler.try_compile(mc, name, code) {
                Ok(f) => {
                    root.yieldable = true;
                    let res: LuaResult = root.borrow_mut().run(mc, Gc::new(mc, f));

                    // let res=root..run(mc, Gc::new(mc,f));
                    res
                }
                Err(er) => Err(er),
            }
        });
        let out = self.drive(out);
        // `last_return` exists only for `extract_snippet`, which reads it inside its own
        // mutation; don't let a plain run keep the returned value alive until the next one.
        #[cfg(feature = "snippets")]
        self.arena
            .mutate_root(|_, root| root.borrow_mut().last_return = None);
        // End-of-cycle incremental collection (see `collect`).
        self.arena.collect_debt();
        out
    }

    /// Extract a [`Snippet`](crate::snippet::Snippet) from a script. `code` is **run** in this
    /// VM and must *return* the function to capture, e.g.
    /// `local gain = 0.5  return function(p) return math.sin(p) * gain end`. Locals the function
    /// closes over are captured **by value** (they must be value-typed: numbers, strings,
    /// booleans, pure-data tables); globals it references are classified against this VM's
    /// globals (value → snapshot, reference → resolve from the snippet VM at run time).
    ///
    /// A host native that receives a function `Value` directly can call
    /// [`Snippet::extract`](crate::snippet::Snippet::extract) on it instead — that is the
    /// primary embedding path (e.g. `instr(1, function(p) ... end)`).
    #[cfg(feature = "snippets")]
    pub fn extract_snippet(
        &mut self,
        name: Option<&str>,
        code: &str,
        compiler: &mut Compiler,
    ) -> Result<crate::snippet::Snippet, String> {
        let join = |e: ErrorOut| {
            e.errors
                .iter()
                .map(|t| format!("{}", t.code))
                .collect::<Vec<_>>()
                .join("; ")
        };
        // Compile, run and read the returned value inside one mutation so `last_return` is
        // consumed here and never outlives the run (plain `run` clears it).
        let out = self.arena.mutate_root(|mc, root| {
            let f = compiler.try_compile(mc, name, code).map_err(join)?;
            let vm = root.borrow_mut();
            vm.run(mc, Gc::new(mc, f)).map_err(join)?;
            // The root frame has returned; its locals are gone from the live stack, so make
            // sure every upvalue a returned closure captured is closed (holds its own copy)
            // before we read it.
            vm.close_all_upvalues(mc);
            let value = vm.last_return.take().unwrap_or(Value::Nil);
            crate::snippet::Snippet::extract(&vm, &value).map_err(|e| e.to_string())
        });
        self.arena.collect_debt();
        out
    }

    /// Build a snippet into a **fresh, isolated VM** (its own arena and standard library, the
    /// snippet's globals injected, the materialized closure stored) and return it as a
    /// [`SnippetVm`](crate::snippet::SnippetVm) you can call repeatedly. Fully decoupled from the
    /// VM that defined it — build it on whatever thread will run it.
    #[cfg(feature = "snippets")]
    pub fn build_snippet(
        snippet: &crate::snippet::Snippet,
    ) -> Result<crate::snippet::SnippetVm, String> {
        crate::snippet::SnippetVm::build(snippet)
    }

    /// One-shot convenience: build the snippet into a fresh VM and run it once. Equivalent to
    /// `build_snippet(snippet)?.call(&args)`.
    #[cfg(feature = "snippets")]
    pub fn run_snippet(
        snippet: &crate::snippet::Snippet,
        args: Vec<ExVal>,
    ) -> Result<ExVal, String> {
        Lua::build_snippet(snippet)?.call(&args)
    }

    /// Materialize `snippet` into this (fresh) VM and store its closure in the snippet slot.
    #[cfg(feature = "snippets")]
    pub(crate) fn snippet_install(
        &mut self,
        snippet: &crate::snippet::Snippet,
    ) -> Result<(), SiltError> {
        let r = self.enter(|vm, mc| {
            let closure = crate::snippet::instantiate(snippet, vm, mc)?;
            vm.snippet_closure = Some(closure);
            Ok(())
        });
        self.arena.collect_debt();
        r
    }

    /// Call the installed snippet with `ExVal` arguments; the single result comes back as an
    /// `ExVal` (a returned table is deep-copied out).
    #[cfg(feature = "snippets")]
    pub(crate) fn snippet_call(&mut self, args: &[ExVal]) -> Result<ExVal, SiltError> {
        let out = self.enter(|vm, mc| {
            let closure = vm.snippet_closure.clone().ok_or_else(|| {
                SiltError::Custom("no snippet installed in this VM".to_string())
            })?;
            let mut arg_vals: Vec<Value> = Vec::with_capacity(args.len());
            for a in args {
                arg_vals.push(a.into_value(vm, mc)?);
            }
            let result = vm.call_protected(mc, closure, &arg_vals)?;
            Ok(ExVal::from(result))
        });
        self.arena.collect_debt();
        out
    }

    /// Hot path for numeric snippets (a synth voice, an easing curve …): call the installed
    /// snippet with `f64` arguments and read a single number back, with no `ExVal`
    /// marshalling and no heap allocation beyond the VM stack. Integers are widened; any
    /// other result type is an error.
    #[cfg(feature = "snippets")]
    pub(crate) fn snippet_call_f64(&mut self, args: &[f64]) -> Result<f64, SiltError> {
        const MAX_ARGS: usize = 8;
        self.enter(|vm, mc| {
            let closure = vm.snippet_closure.clone().ok_or_else(|| {
                SiltError::Custom("no snippet installed in this VM".to_string())
            })?;
            if args.len() > MAX_ARGS {
                return Err(SiltError::Custom(format!(
                    "snippet f64 call takes at most {} arguments",
                    MAX_ARGS
                )));
            }
            let mut buf: [Value; MAX_ARGS] = Default::default();
            for (slot, a) in buf.iter_mut().zip(args) {
                *slot = Value::Number(*a);
            }
            match vm.call_protected(mc, closure, &buf[..args.len()])? {
                Value::Number(n) => Ok(n),
                Value::Integer(i) => Ok(i as f64),
                Value::Infinity(pos) => Ok(if pos { f64::INFINITY } else { f64::NEG_INFINITY }),
                other => Err(SiltError::Custom(format!(
                    "snippet returned {} where a number was expected",
                    other
                ))),
            }
        })
        // No `collect_debt` here: SnippetVm batches collection every N calls (a numeric
        // snippet allocates nothing per call, and the debt check itself costs on the
        // hot path).
    }

    pub fn compile(
        &mut self,
        name: Option<&str>,
        code: &str,
        compiler: &mut Compiler,
    ) -> LuaResult {
        self.arena
            .mutate_root(|mc, vm| match compiler.try_compile(mc, name, code) {
                Ok(f) => {
                    vm.borrow_mut().root = Gc::new(mc, f);
                    Ok(ExVal::Nil)
                }
                Err(err) => Err(err),
            })
    }

    /// Compile `code` and print its bytecode (every chunk, nested functions too)
    /// to stdout. A development aid, e.g. `cargo run --example disassemble f.lua`.
    pub fn disassemble(&mut self, name: Option<&str>, code: &str, compiler: &mut Compiler) -> LuaResult {
        self.arena.mutate_root(|mc, _| match compiler.try_compile(mc, name, code) {
            Ok(f) => {
                f.chunk.print_chunk(&f.name);
                Ok(ExVal::Nil)
            }
            Err(err) => Err(err),
        })
    }

    pub fn cycle(&mut self) -> LuaResult {
        let out = self.arena.mutate_root(|mc, vm| {
            vm.yieldable = true;
            vm.cycle(mc)
        });
        let out = self.drive(out);
        self.arena.collect_debt();
        out
    }

    /// Hotswap the file `name` from `old_source` (what was last loaded under that name) to
    /// `new_source`, with minimal disruption to runtime state. See [`VM::hotswap`]:
    /// changed function bodies swap in live, a changed root runs that file again, and
    /// globals are never cleared, so other files and the host's natives are untouched.
    ///
    /// Pass the same `Compiler` instance used for the initial compilation.
    #[cfg(feature = "hot-swap")]
    pub fn hotswap(
        &mut self,
        name: Option<&str>,
        old_source: &str,
        new_source: &str,
        compiler: &mut Compiler,
    ) -> Result<HotswapResult, ErrorOut> {
        let out = self.arena.mutate_root(|mc, vm| {
            vm.borrow_mut()
                .hotswap(mc, name, old_source, new_source, compiler)
        });
        // A hotswap orphans whole prototype/closure subtrees (the replaced code).
        // Do a full collection so they're reclaimed now — the new code stays live via
        // the root and the redirect cells, both of which the collector traces.
        self.arena.collect_all();
        out
    }

    /// [`hotswap`](Self::hotswap) for function bodies only: a change it can't apply live
    /// returns `RootChanged` with nothing run, so the host decides whether to reload.
    #[cfg(feature = "hot-swap")]
    pub fn hotswap_functions(
        &mut self,
        name: Option<&str>,
        old_source: &str,
        new_source: &str,
        compiler: &mut Compiler,
    ) -> Result<HotswapResult, ErrorOut> {
        let out = self.arena.mutate_root(|mc, vm| {
            vm.borrow_mut()
                .hotswap_functions(mc, name, old_source, new_source, compiler)
        });
        self.arena.collect_all();
        out
    }

    /// enter into the VM state to modify the VM directly
    pub fn enter<F, T>(&mut self, mut closure: F) -> T
    where
        F: for<'a> FnMut(&mut VM<'a>, &Mutation<'a>) -> T,
    {
        self.arena.mutate_root(move |mc, vm| {
            closure(vm, mc)
            // Ok(ExVal::Nil)

            // vm.borrow_mut().cycle(mc)
        })
    }

    /// Loads lua code into a callable function and returns a useable index to call it via
    /// vm.call(ref)
    pub fn load_fn(
        &mut self,
        compiler: &mut Compiler,
        name: Option<&str>,
        code: &str,
    ) -> Result<usize, ErrorOut> {
        self.arena
            .mutate_root(|mc, vm| vm.load_fn(mc, compiler, name, code))
    }

    /// call an internal function by index provided from the load function. Ideally call this after
    /// entering the VM context otherwise calling here will open and close the arena
    /// each time
    pub fn call(&mut self, name: Option<&str>, index: usize) -> LuaResult {
        self.call_with_params::<Vec<()>>(name, index, vec![])
        // Ok(ExVal::Nil)
    }

    /// call an internal function by index with parameters
    pub fn call_with_params<T>(&mut self, name: Option<&str>, index: usize, params: T) -> LuaResult
    where
        T: for<'e> ToLuaMulti<'e>,
    {
        let out = self
            .arena
            .mutate_root(|mc, vm| {
                vm.yieldable = true;
                vm.call_fn(mc, name, index, params)
            });
        let out = self.drive(out);
        self.arena.collect_debt();
        out
        // rr
        // Ok(ExVal::Nil)
    }

    /// Call the global function `name` with parameters; `None` when it's nil. See
    /// [`VM::call_global`].
    pub fn call_global<T>(&mut self, name: &str, params: T) -> Option<LuaResult>
    where
        T: for<'e> ToLuaMulti<'e>,
    {
        let out = self
            .arena
            .mutate_root(|mc, vm| vm.call_global(mc, name, params));
        self.arena.collect_debt();
        out
    }

    //     pub fn register<N>(&mut self, name: &str, function: N)
    //         where
    //             N: for<'a> Fn(&mut VM<'a>, &Mutation<'a>, Vec<Value<'a>>)-> Value<'a>,
    //     {
    //
    // // fn(&mut VM<'lua>, &Mutation<'lua>, Vec<Value<'lua>>) -> Value<'lua>
    //         self.arena
    //             .mutate_root( |mc, vm| {
    //                 // vm.register_native_function(mc, name, function);
    //                 vm.testy(mc, name);
    //             });
    //     }

    // fn fun<'a>(chunk: FunctionObject<'a>) -> FunctionObject<'a> {
    //     chunk
    // }
    //
    // pub fn run_chunk<'a>(&mut self, chunk: FunctionObject<'static>) -> LuaResult {
    //     self.arena.mutate_root(|mc, root| {
    //         let f = Self::fun(chunk);
    //         let res: LuaResult = root.borrow_mut().run(mc, Gc::new(mc, f));
    //         res
    //     });
    //     Ok(ExVal::Nil)
    // }
    // pub fn register(&mut self, name: &str, function: fn(&mut VM<'a>, &Mutation<'a>, Vec<Value<'a>>) -> Value<'a>)
    // {
    //         self.arena
    //             .mutate_root(|mc, vm| vm.register_native_function(mc, name, function))
    //
    // }
}

#[derive(Collect)]
#[collect(no_drop)]
pub struct VM<'gc> {
    /// highest level frame or function object.
    root: Gc<'gc, FunctionObject<'gc>>,
    /// holds our current frame, our function object. At top level is a dupe of root
    body: Gc<'gc, FunctionObject<'gc>>,
    // compiler: Compiler<'lua>,
    // frames: Vec<CallFrame>,
    // dummy_frame: CallFrame,
    /** Instruction to be run at start of loop  */
    /// Value stack. Grown on frame entry (`ensure_stack`) so every frame has
    /// `STACK_HEADROOM` slots; `stack_count` is the top (next free slot).
    stack: Vec<Value<'gc>>,
    stack_count: usize,
    /** Next empty location */
    // stack_top: *mut Value,
    pub globals: Gc<'gc, RefLock<Table<'gc>>>, // TODO store strings as identifer usize and use that as key
    pub primative_meta_tables: Vec<Gc<'gc, RefLock<Table<'gc>>>>,
    /// The `string` and `vec` libraries, where `s:upper()` and `v:length()` find
    /// their methods. Held directly, like Lua's string metatable, so a method call
    /// skips the globals lookup and reassigning the global doesn't break methods.
    /// Nil until the standard library loads.
    string_lib: Value<'gc>,
    vec_lib: Value<'gc>,
    // original CI code uses linked list, most recent closed upvalue is the first and links to previous closed values down the chain
    // allegedly performance of a linked list is heavier then an array and shifting values but is that true here or the opposite?
    // resizing a sequential array is faster then non sequential heap items, BUT since we'll USUALLY resolve the upvalue on the top of the list we're derefencing once to get our Upvalue vs an index lookup which is slightly slower.
    // TODO TLDR: benchmark this
    open_upvalues: Vec<Gc<'gc, RefLock<UpValue<'gc>>>>,
    // references: Vec<Reference>,
    // TODO should we store all strings in their own table/array for better equality checks? is this cheaper?
    // obj

    // TODO GC gray_stack
    // gray_stack: Vec<Value>,
    // TODO temporary solution to a hash id
    table_counter: RefCell<usize>,
    /// The arena's metrics, which tables report their buffer sizes to.
    #[collect(require_static)]
    metrics: gc_arena::metrics::Metrics,
    // a useful index to reference the current root table on a stack, used for userdata
    // table_op_index: usize,
    // meta_lookup: HashMap<String, MetaMethod>,
    // string_meta: Option<Gc<Table>>,
    pub userdata_registry: UserDataRegistry<'gc>,
    userdata_stack: Option<UDVec>,
    /// Used to quickly run in-VM functions externally
    external_functions: Vec<Gc<'gc, FunctionObject<'gc>>>,
    /// Set by `run_closure` for the loop it is about to start: hand the result back
    /// as a real `Value` in `raw_result` instead of converting it to an `ExVal`.
    raw_return: bool,
    /// The value returned by the last nested run that asked for `raw_return`.
    raw_result: Value<'gc>,
    /// Snippets: the value the last root `RETURN` produced (so a closure a script returns can
    /// be extracted — `ExVal` has no function form).
    #[cfg(feature = "snippets")]
    pub(crate) last_return: Option<Value<'gc>>,
    /// Snippets: in a snippet VM, the materialized snippet closure.
    #[cfg(feature = "snippets")]
    pub(crate) snippet_closure: Option<Value<'gc>>,
    /// Reused buffer for marshalling a native call's `fn + args` off the stack, so each
    /// native call doesn't heap-allocate a fresh Vec (see the CALL handler). Taken out
    /// via `mem::take` during the call to avoid aliasing `&mut VM`, then restored.
    arg_scratch: Vec<Value<'gc>>,
    /// While a script-called native runs: the calling code and the index of its CALL
    /// instruction, for [`call_site`](Self::call_site). Saved and restored around each
    /// call, so a native that calls back into script still sees its own caller.
    native_caller: Option<(Gc<'gc, FunctionObject<'gc>>, usize)>,
    /// Where the values of an open call or `...` start (Lua's `f(g())`,
    /// `return a, f()`, `{f()}`), for the instruction right after it to count
    /// them. On the VM rather than a dispatch-loop local: the loop's register
    /// allocation is sensitive enough that a local touched by several arms slowed
    /// every benchmark.
    pending_multiret: Option<usize>,
    /// A top-level run paused so the collector can run (see `Lua::drive`): its frames,
    /// resumed by `VM::resume`, and how to wrap it up once it returns.
    suspended: Option<Vec<CallFrame<'gc>>>,
    finish: Finish,
    /// Lets the outermost interpreter loop pause for collection. Only `Lua`'s entry
    /// points set it, since they are the ones that collect and resume.
    yieldable: bool,
    /// Nesting depth of `process`: a native calling back into Lua (pcall, gsub, sort)
    /// runs a nested loop on the Rust stack, which can't be parked, so only depth 1 pauses.
    depth: u32,
}

/// What a top-level run does after its last RETURN.
#[derive(Collect, Clone, Copy)]
#[collect(require_static)]
enum Finish {
    /// A chunk (`execute`): close upvalues into its slots and clear the stack.
    Chunk,
    /// A stored function (`call_fn`): reset the stack.
    Call,
}

/// Allocation debt (bytes) at which the outermost loop pauses so the collector can run.
/// Without this a long loop that allocates (strings, tables) would hold every
/// allocation until the script returned.
const YIELD_DEBT: f64 = 64.0 * 1024.0;

/// Slots guaranteed above a frame's base when it is entered (see `VM::ensure_stack`).
const STACK_HEADROOM: usize = 256;
/// Hard cap on stack height; a call past this is a `StackOverflow` error rather
/// than unbounded growth (PUC-Lua's LUAI_MAXSTACK is the same figure).
const MAX_STACK: usize = 1_000_000;
/// How deep interpreter loops may nest (a native or metamethod calling back into a
/// script function starts a new loop on the Rust stack). Each level costs roughly
/// 40 KB of stack in a debug build (the unoptimized dispatch loop's frame) and under
/// 10 KB optimized, so these stay well inside a 2 MB thread stack.
const MAX_NESTED_RUNS: u32 = if cfg!(debug_assertions) { 24 } else { 64 };

/// Per-run context threaded through the interpreter: the GC mutation handle.
pub(crate) struct Ephemeral<'a, 'g> {
    pub(crate) mc: &'a Mutation<'g>,
}

impl<'a, 'g> Ephemeral<'a, 'g> {
    pub fn new(mc: &'a Mutation<'g>) -> Self {
        Ephemeral { mc }
    }
}

// #[allow(dead_code)]
// fn wrap<'gc, T: Collect>(mc: &Mutation<'gc>, value: T) -> ObjectPtr<'gc, T> {
//     Gc::new(mc, RefLock::new(value))
// }

// fn new_body<'a, 'b>(mc: &Mutation<'a>) -> Gc<'a, RefLock<FunctionObject<'b>>>
// where
//     'a: 'b,
// {
//     // Gc::new(mc, RefLock::new(FunctionObject::new(None, false)))
//     wrap_obj(mc, FunctionObject::new(None, false))
// }

impl<'gc> VM<'gc> {
    /** Create a new lua compiler and runtime */
    pub fn new(mc: &Mutation<'gc>) -> Self {
        // TODO try the hard way
        // force array to be 256 Values
        // let stack = unsafe {
        //     std::alloc::alloc(std::alloc::Layout::array::<Value>(256).unwrap()) as *mut [Value; 256]
        // };
        // let stack: [Value; 256] = [const { Value::Nil }; 256];
        // let mut arena = LuaArena::new(|mc| {
        //     Gc::new(mc, RefLock::new(FunctionObject::new(None, false)))
        // Gc::new(mc, RefLock::new(Value::Nil))
        // mc.alloc_many(256)
        // });

        // let mut arena = Arena::<Rootable![NodePtr<'_, i32>]>::new(|mc| {
        //     // Create a simple linked list with three links.
        //     //
        //     // 1 <-> 2 <-> 3 <-> 4

        //     let one = new_node(mc, 1);
        //     let two = new_node(mc, 2);
        //     let three = new_node(mc, 3);
        //     let four = new_node(mc, 4);

        //     node_join(mc, one, two);
        //     node_join(mc, two, three);
        //     node_join(mc, three, four);

        //     // We return the pointer to 1 as our root
        //     one
        // });

        let stack = vec![Value::Nil; STACK_HEADROOM];
        Self {
            // compiler: Compiler::new(),
            root: Gc::new(mc, FunctionObject::new(None, false)),
            body: Gc::new(mc, FunctionObject::new(None, false)),
            // dummy_frame: CallFrame::new(Rc::new(FunctionObject::new(None, false))),
            // frames: vec![],
            // ip: 0 as *const OpCode,
            // stack, //: unsafe { *stack },
            stack_count: 0,
            stack,
            // stack_top,
            globals: Gc::new(mc, RefLock::new(Table::new(mc.metrics(), 0))), //Gc::new(mc, gtable),
            primative_meta_tables: vec![],
            string_lib: Value::Nil,
            vec_lib: Value::Nil,
            open_upvalues: vec![],
            table_counter: RefCell::new(1),
            metrics: mc.metrics().clone(),
            userdata_registry: UserDataRegistry::new(),
            userdata_stack: Some(UDVec(vec![])),
            external_functions: vec![],
            raw_return: false,
            raw_result: Value::Nil,
            #[cfg(feature = "snippets")]
            last_return: None,
            #[cfg(feature = "snippets")]
            snippet_closure: None,
            arg_scratch: Vec::with_capacity(8),
            native_caller: None,
            pending_multiret: None,
            suspended: None,
            finish: Finish::Chunk,
            yieldable: false,
            depth: 0,
        }
    }

    /// set a built Function Object as root and run it
    pub fn run(
        &mut self,
        mc: &Mutation<'gc>,
        object: Gc<'gc, FunctionObject<'gc>>,
    ) -> Result<ExVal, ErrorOut> {
        self.execute(mc, object)
    }

    /// compile and run lua once
    pub fn build_and_run(
        &mut self,
        mc: &Mutation<'gc>,
        name: Option<&str>,
        code: &str,
        compiler: &mut Compiler,
    ) -> Result<ExVal, ErrorOut> {
        match compiler.try_compile(mc, name, code) {
            Ok(f) => {
                let fun = Gc::new(mc, f);
                self.run(mc, fun)
            }
            Err(er) => Err(er),
        }
    }

    /// run through the full program again, keeping previous state. This will redeclare top level
    /// code too. Ideally you will want to directly run a function via call_by_index after load_fn
    /// or store_fn
    pub fn cycle(&mut self, mc: &Mutation<'gc>) -> Result<ExVal, ErrorOut> {
        self.execute(mc, self.root)
    }

    /// Hotswap Lua source code with minimal VM disruption.
    ///
    /// `old_source` is what was last loaded under `name` and `new_source` its edit. Both
    /// are compiled and compared by their code, not their lines, so re-spacing,
    /// comments and inserted lines are no change. Each file is its own scope: only the
    /// functions `old_source` defined and its own root are touched, never another file's
    /// globals, and globals are never cleared.
    ///
    /// - **Only function bodies changed** → `FunctionChanged(names)`, applied live: a
    ///   changed top-level global function is rebound to the new body with its captured
    ///   upvalues kept, and a changed nested function is redirected so every closure
    ///   already made from it runs the new body. Root code is not run again.
    /// - **The file's root code changed** → `RootChanged`: the new source runs again as
    ///   that file's root. What it assigns is reassigned; any other state, including
    ///   globals a function changed at run time, stays. Also the answer when a changed
    ///   function can't be swapped in place (a `local function`, or a global that no
    ///   longer holds this file's closure).
    /// - **Nothing that runs differently** → `NoChange`. Functions that only moved get
    ///   their new line numbers, so errors still point at the right lines.
    #[cfg(feature = "hot-swap")]
    pub fn hotswap(
        &mut self,
        mc: &Mutation<'gc>,
        name: Option<&str>,
        old_source: &str,
        new_source: &str,
        compiler: &mut Compiler,
    ) -> Result<HotswapResult, ErrorOut> {
        self.hotswap_inner(mc, name, old_source, new_source, compiler, true)
    }

    /// [`hotswap`](Self::hotswap) for function bodies only: a change it can't apply live
    /// returns `RootChanged` with nothing run or changed, leaving the host to decide
    /// whether to reload the file.
    #[cfg(feature = "hot-swap")]
    pub fn hotswap_functions(
        &mut self,
        mc: &Mutation<'gc>,
        name: Option<&str>,
        old_source: &str,
        new_source: &str,
        compiler: &mut Compiler,
    ) -> Result<HotswapResult, ErrorOut> {
        self.hotswap_inner(mc, name, old_source, new_source, compiler, false)
    }

    #[cfg(feature = "hot-swap")]
    fn hotswap_inner(
        &mut self,
        mc: &Mutation<'gc>,
        name: Option<&str>,
        old_source: &str,
        new_source: &str,
        compiler: &mut Compiler,
        reload_root: bool,
    ) -> Result<HotswapResult, ErrorOut> {
        if old_source == new_source {
            return Ok(HotswapResult::NoChange);
        }
        let new_root = Gc::new(mc, compiler.try_compile(mc, name, new_source)?);
        // Old source that no longer compiles can't be compared: reload the file.
        let plan = match compiler.try_compile(mc, name, old_source) {
            Ok(old_root) => self.plan_hotswap(Gc::new(mc, old_root), new_root),
            Err(_) => None,
        };
        let Some(swaps) = plan else {
            if reload_root {
                self.root = new_root;
                self.execute(mc, new_root)?;
            }
            return Ok(HotswapResult::RootChanged);
        };

        let mut names = vec![];
        for swap in swaps {
            match swap {
                Swap::Rebind { global, closure, new, changed } => {
                    if let Some(n) = changed {
                        names.push(n);
                    }
                    let c = Gc::new(mc, Closure::new(new, closure.upvalues.clone()));
                    self.globals
                        .borrow_mut(mc)
                        .set(Value::String(LuaStr::gc(mc, global)), Value::Closure(c));
                }
                Swap::Redirect { old, new, name } => {
                    names.push(name);
                    // `swap` lives inside an allocated Gc, so the new pointer goes
                    // through the write barrier.
                    let cell = gc_arena::barrier::unlock!(Gc::write(mc, old), FunctionObject, swap);
                    cell.set(Some(new));
                }
            }
        }
        // `cycle` runs `root`: keep it current when it is this file.
        if self.root.name == new_root.name {
            self.root = new_root;
        }
        if names.is_empty() {
            Ok(HotswapResult::NoChange)
        } else {
            Ok(HotswapResult::FunctionChanged(names))
        }
    }

    /// What applies `new_root` over the live code `old_root` compiled to, or `None` when
    /// it takes running the file's root again: its own code changed, or a changed
    /// function has no live closure of this file's to swap in place.
    #[cfg(feature = "hot-swap")]
    fn plan_hotswap(
        &self,
        old_root: Gc<'gc, FunctionObject<'gc>>,
        new_root: Gc<'gc, FunctionObject<'gc>>,
    ) -> Option<Vec<Swap<'gc>>> {
        if !same_own(old_root, new_root) {
            return None;
        }
        let mut swaps = vec![];
        let fn_consts = (0..new_root.chunk.constants_len())
            .filter(|&k| matches!(new_root.chunk.get_constant(k as crate::code::ConstIndex), Value::Function(_)));
        for k in fn_consts {
            let k16 = k as crate::code::ConstIndex;
            let (Value::Function(old), Value::Function(new)) =
                (old_root.chunk.get_constant(k16), new_root.chunk.get_constant(k16))
            else {
                unreachable!("same_own keeps function constants at the same indices")
            };
            let (old, new) = (*old, *new);
            let unchanged = same_fn(old, new);
            if unchanged && same_lines(old, new) {
                continue;
            }
            // The live closure this file bound the function to, if the global still
            // holds it: anything else (another file's function of the same name, a
            // value the program stored there since) is not ours to replace.
            let live = bound_global(&new_root, k).and_then(|global| {
                match self.globals.borrow().get_str(global.as_str()) {
                    Some(Value::Closure(c)) if same_fn(c.function, old) => Some((global, *c)),
                    _ => None,
                }
            });
            let Some((global, closure)) = live else {
                if unchanged {
                    continue; // only its lines moved, and there's nothing to refresh
                }
                return None;
            };
            let fn_name = || new.name.clone().unwrap_or_else(|| global.clone());
            if unchanged {
                // same code on new lines: rebind so errors report where it is now
                swaps.push(Swap::Rebind { global, closure, new, changed: None });
                continue;
            }
            match plan_swaps(closure.function, new) {
                SwapPlan::Nested(redirects) if !redirects.is_empty() => {
                    swaps.extend(
                        redirects.into_iter().map(|(old, new, name)| Swap::Redirect { old, new, name }),
                    );
                }
                _ => {
                    let changed = Some(fn_name());
                    swaps.push(Swap::Rebind { global, closure, new, changed });
                }
            }
        }
        Some(swaps)
    }

    /// Identical to run (mostly), set a built Function Object as root and run it
    pub fn execute(
        &mut self,
        mc: &Mutation<'gc>,
        object: Gc<'gc, FunctionObject<'gc>>,
    ) -> Result<ExVal, ErrorOut> {
        // TODO param is a reference of &'a
        // self.ip = object.chunk.code.as_ptr();
        // frame.ip = object.chunk.code.as_ptr();
        // frame.slots = self.stack ???
        // let rstack = self.stack.as_ptr();
        #[cfg(feature = "dev-out")]
        object.chunk.print_chunk(&None);
        // Each top-level execute is a fresh invocation on an empty stack (ep starts
        // at the base, the root frame's snapshot is 0). stack_count must match, or
        // it creeps up ~1 per call (the pushed function slot is never reclaimed)
        // and after ~255 calls the position math runs off the [Value; 256] array,
        // corrupting state and hanging the VM.
        self.stack_count = 0;
        self.ensure_stack();
        let mut ep = Ephemeral::new(mc);
        self.body = object;
        let closure = Gc::new(mc, Closure::new(object, vec![]));

        let frame = CallFrame::new(closure, 0, 0, 0);
        self.push(Value::Function(object)); // frame base / self slot
        let frames = vec![frame];
        let out = self.process(&mut ep, frames);
        self.finish_run(mc, Finish::Chunk, out)
    }

    /// Take the weak handles of the userdata created since the last drain (the VM keeps
    /// the strong references; a handle whose userdata was collected reports
    /// `is_dropped()`).
    ///
    /// A host that never drains does not leak: once the list holds a few hundred
    /// entries, handles whose userdata has been collected are swept out as new ones
    /// are added, so it stays proportional to the number of live userdata. A swept
    /// handle is simply absent from the next drain, and after a sweep
    /// `UserDataWrapper::stack_index` (the position at creation) no longer matches the
    /// handle's position in the drained list. Hosts that have no use for the list can
    /// turn it off with [`set_userdata_tracking`](Self::set_userdata_tracking).
    pub fn drain_userdata(&mut self) -> Vec<WeakWrapper> {
        match &mut self.userdata_stack {
            Some(u) => std::mem::take(&mut u.0),
            None => vec![],
        }
    }

    /// Whether `create_userdata` records a weak handle for [`drain_userdata`]
    /// (on by default). Turning it off drops any handles not yet drained and makes
    /// creation cheaper; `drain_userdata` then returns nothing.
    pub fn set_userdata_tracking(&mut self, on: bool) {
        match (on, &self.userdata_stack) {
            (true, None) => self.userdata_stack = Some(UDVec(vec![])),
            (false, Some(_)) => self.userdata_stack = None,
            _ => {}
        }
    }

    /// compile lua code and store as function, return callable index
    pub fn load_fn<'a>(
        &mut self,
        mc: &'a Mutation<'gc>,
        compiler: &mut Compiler,
        name: Option<&str>,
        code: &str,
    ) -> Result<usize, ErrorOut> {
        match compiler.try_compile(mc, name, code) {
            Ok(f) => {
                let fun = Gc::new(mc, f);
                Ok(self.store_fn(fun))
            }
            Err(er) => Err(er),
        }
    }

    /// insert a function object and return the callable index
    pub fn store_fn(&mut self, o: Gc<'gc, FunctionObject<'gc>>) -> usize {
        let u = self.external_functions.len();
        self.external_functions.push(o);
        u
    }

    /// Make sure a frame entered at the current height has `STACK_HEADROOM` slots
    /// above it. Called on every frame push; pushes within a frame then stay in
    /// bounds (the compiler caps locals at 255), and `stack[..]` indexing is the
    /// backstop. The old fixed `[Value; 256]` array silently ran off its end under
    /// deep recursion; this grows instead.
    #[inline]
    fn ensure_stack(&mut self) {
        self.ensure_stack_for(0);
    }

    /// `recv.name` on anything but a table or vector, out of the dispatch loop:
    /// userdata (not rare, so not `#[cold]`), and the errors.
    #[inline(never)]
    fn get_field_slow(&mut self, ep: &mut Ephemeral<'_, 'gc>, key: Value<'gc>) -> Result<(), SiltError> {
        self.push(key);
        self.operate_table(ep, 1, None)
    }

    /// Room for `n` more values than the usual headroom: a native's results or a
    /// spread can be longer than any frame's own slots.
    #[inline]
    fn ensure_stack_for(&mut self, n: usize) {
        let need = self.stack_count + n + STACK_HEADROOM;
        if self.stack.len() < need {
            self.grow_stack(need);
        }
    }

    #[cold]
    #[inline(never)]
    fn grow_stack(&mut self, need: usize) {
        self.stack.resize(need, Value::Nil);
    }

    /// push value to stack
    #[inline]
    pub(crate) fn push(&mut self, value: Value<'gc>) {
        devout!(" | push: {}", value);
        self.stack[self.stack_count] = value;
        self.stack_count += 1;
    }

    pub(crate) fn push_nils(&mut self, amount: usize) {
        devout!(" | push nils x{}", amount);
        for _ in 0..amount {
            self.push(Value::Nil);
        }
    }

    /// Push `need` slots: the first `values` (or the last, reversed, with
    /// `is_rev`) and then whatever was already in the remaining slots.
    pub(crate) fn pushn(&mut self, values: &[Value<'gc>], need: usize, is_rev: bool) {
        devout!(" | push_n: values x {}, need {}", values.len(), need);
        if is_rev {
            let mut vv = values.iter().rev();
            for _ in 0..need {
                if let Some(v) = vv.next() {
                    devout!("pushn -> {}", v);
                    self.stack[self.stack_count] = v.clone();
                };
                self.stack_count += 1;
            }
        } else {
            let mut vv = values.iter();
            for _ in 0..need {
                if let Some(v) = vv.next() {
                    devout!("pushn -> {}", v);
                    self.stack[self.stack_count] = v.clone();
                };
                self.stack_count += 1;
            }
        }
    }

    /** pop N number of values from stack */
    fn popn_drop(&mut self, n: u8) {
        self.stack_count -= n as usize;
    }

    #[cfg(feature = "dev-out")]
    fn print_upvalues(&self) {
        self.open_upvalues.iter().enumerate().for_each(|(i, up)| {
            println!("{}:{}", i, up.borrow());
        });
    }

    /// Block end: the top `n` locals go out of scope and each has an open
    /// upvalue. Close each from its own slot (not from whatever sits on top —
    /// with several captured locals those are different slots) and pop them.
    fn close_n_upvalues(&mut self, ep: &mut Ephemeral<'_, 'gc>, n: u8) {
        #[cfg(feature = "dev-out")]
        self.print_upvalues();
        let start = self.open_upvalues.len() - n as usize;
        for up in self.open_upvalues.drain(start..) {
            up.borrow_mut(ep.mc).close(&mut self.stack);
        }
        self.stack_count -= n as usize;
    }

    /// Close every open upvalue that points at or above slot `last` (the
    /// returning frame's base) and drop it from `open_upvalues`. Closing moves
    /// the captured value off the soon-to-be-reclaimed stack into the UpValue's
    /// own heap cell, so surviving closures keep seeing the right value after
    /// the frame is gone. We must `borrow_mut` the actual Gc cell here — closing
    /// a copy would leave the real cell open on a dead slot.
    /// Most returns have none open, so that check is inline and the scan isn't.
    #[inline]
    fn close_upvalues_by_return(&mut self, mc: &Mutation<'gc>, last: usize) {
        if !self.open_upvalues.is_empty() {
            self.close_open_upvalues(mc, last);
        }
    }

    #[inline(never)]
    fn close_open_upvalues(&mut self, mc: &Mutation<'gc>, last: usize) {
        #[cfg(feature = "dev-out")]
        self.print_upvalues();
        let mut i = 0;
        while i < self.open_upvalues.len() {
            let loc = self.open_upvalues[i].borrow().slot();
            if matches!(loc, Some(s) if s >= last) {
                let up = self.open_upvalues.remove(i);
                up.borrow_mut(mc).close(&mut self.stack);
            } else {
                i += 1;
            }
        }
    }

    /// The live value stack (for reading open upvalues from outside the interpreter loop).
    #[cfg(any(feature = "snippets", feature = "wgsl"))]
    pub(crate) fn stack_slice(&self) -> &[Value<'gc>] {
        &self.stack
    }

    /// Close every open upvalue, moving each captured value into its own cell. Used after a
    /// root run has returned, when the stack slots those upvalues alias are no longer live.
    #[cfg(feature = "snippets")]
    pub(crate) fn close_all_upvalues(&mut self, mc: &Mutation<'gc>) {
        self.close_upvalues_by_return(mc, 0);
    }

    /// Like [`close_upvalues_by_return`](Self::close_upvalues_by_return) but leaves the
    /// stack slots in place: used when the returning frame's result has not been popped yet.
    fn close_upvalues_keeping(&mut self, mc: &Mutation<'gc>, last: usize) {
        let mut i = 0;
        while i < self.open_upvalues.len() {
            let loc = self.open_upvalues[i].borrow().slot();
            if matches!(loc, Some(s) if s >= last) {
                let up = self.open_upvalues.remove(i);
                up.borrow_mut(mc).close_keep(&self.stack);
            } else {
                i += 1;
            }
        }
    }

    /** pop and return top of stack */
    #[inline]
    fn pop(&mut self) -> Value<'gc> {
        self.stack_count -= 1;
        let v = take(&mut self.stack[self.stack_count]);
        devout!(" | pop: {}", v);
        v
    }

    /// Pop `offset` values and return the lowest of them.
    fn pop_offset(&mut self, offset: usize) -> Value<'gc> {
        for _ in 1..offset {
            self.pop();
        }
        self.pop()
    }

    fn popn(&mut self, n: usize) -> Vec<Value<'gc>> {
        let start = self.stack_count - n;
        let values: Vec<Value<'gc>> = self.stack[start..self.stack_count]
            .iter_mut()
            .map(take)
            .collect();
        self.stack_count = start;
        values
    }

    /** Look and get immutable reference to top of stack */
    #[inline]
    fn peek(&self) -> &Value<'gc> {
        &self.stack[self.stack_count - 1]
    }

    /** Look and get mutable reference to top of stack */
    #[inline]
    fn peek_mut(&mut self) -> &mut Value<'gc> {
        &mut self.stack[self.stack_count - 1]
    }

    /** Reference to the value `n` below the top (1 = top) */
    #[inline]
    fn grab(&self, n: usize) -> &Value<'gc> {
        &self.stack[self.stack_count - n]
    }

    /** Look down N amount of stack and return immutable reference */
    #[inline]
    fn peekn(&self, n: u8) -> &Value<'gc> {
        &self.stack[self.stack_count - n as usize - 1]
    }

    // pub fn evaluate(&mut self, source: &str) -> FunctionObject<'lua> {
    //     self.compiler.compile(source.to_owned())
    // }

    /// The actual crawl through the entire root function object until it completes. This does not
    /// clear state on subsequent re-runs so variables could get redefined without any checks ( if
    /// x~=nil then x=1 end for instance )
    /// Call `func` with `args` in protected mode (for `pcall`): run it to completion
    /// on a nested interpreter loop that begins at the current stack top, so the
    /// caller's stack and frames are left intact. Returns the function's first result
    /// on success, or the error it raised — the error never propagates past here.
    ///
    /// Results round-trip through `ExVal`, so a returned *table* is copied (reference
    /// identity is not preserved); adequate for pcall's error-handling and scalar
    /// return cases, which is the overwhelming majority of usage.
    /// Run closure `c` with `args` on a nested interpreter loop that begins at the
    /// current stack top, leaving the caller's stack and frames intact. Shared by
    /// [`call_protected`](Self::call_protected) and [`call_global`](Self::call_global);
    /// returns the full `ErrorOut` so callers that report errors keep the location.
    ///
    /// With `raw` the result is left in `self.raw_result` as a real `Value` (and the
    /// returned `ExVal` is nil): a table, function or userdata keeps its identity.
    fn run_closure(
        &mut self,
        mc: &Mutation<'gc>,
        c: Gc<'gc, Closure<'gc>>,
        args: &[Value<'gc>],
        raw: bool,
    ) -> Result<ExVal, ErrorOut> {
        // Each nested loop is a Rust stack frame; bound them like Lua's C-call limit
        // so runaway re-entry (`f = function() pcall(f) end`) is an error, not a crash.
        if self.depth >= MAX_NESTED_RUNS {
            return Err(ErrorOut {
                errors: vec![ErrorTuple {
                    code: SiltError::StackOverflow,
                    location: (0, 0),
                    end: None,
                }],
                source: None,
                source_index: crate::error::SOURCE_INDEX_UNKNOWN,
            });
        }
        // The nested run starts exactly where the outer `ep` points (the
        // ep.ip == stack[stack_count] invariant), so it cannot disturb the
        // caller's live values below this point.
        let snapshot = self.stack_count;
        self.ensure_stack();
        let mut ep = Ephemeral::new(mc);
        // Lay down [closure, args...] exactly as a normal CALL leaves the stack
        // (function value at the frame base, args above).
        self.push(Value::Closure(c));
        for a in args {
            self.push(a.clone());
        }
        // Mirror the CALL handler's parameter adjust: pad parameters the caller
        // left out with nil (the body would otherwise read stale slots), and for
        // a variadic callee copy `[f, fixed params]` above the overflow so the
        // frame base sits past the varargs (see CallFrame::get_varargs).
        let fixed = if c.is_variadic() {
            c.get_variadic()
        } else {
            c.get_arity()
        };
        let mut ar = args.len() as u8;
        while ar < fixed {
            self.push(Value::Nil);
            ar += 1;
        }
        // Drop extra args for a fixed-arity callee, as CALL does.
        if !c.is_variadic() && ar > fixed {
            self.stack_count -= (ar - fixed) as usize;
            ar = fixed;
        }
        let mut frame = if c.is_variadic() {
            let numfixed = c.get_variadic() as usize;
            let frame_top = self.stack_count;
            self.ensure_stack();
            for i in 0..=numfixed {
                let v = self.stack[snapshot + i].clone();
                self.push(v);
            }
            let mut frame = CallFrame::new(c, snapshot, ar, 1);
            frame.base = frame_top;
            frame
        } else {
            let mut frame = CallFrame::new(c, snapshot, ar, 1);
            frame.base = snapshot;
            frame
        };
        // Every function body begins with a placeholder POP that the main loop
        // skips via its trailing `iterate()` right after a CALL (it never runs).
        // A freshly-entered nested loop would otherwise execute it and eat the
        // top argument, so advance past it here exactly as a normal call does.
        frame.iterate();
        // DEFINE_GLOBAL/SET_GLOBAL read constants from `self.body`; point it at
        // the running function for the duration, then restore.
        let saved_body = self.body;
        self.body = c.function;
        self.raw_return = raw;
        let result = self.process(&mut ep, vec![frame]);
        self.raw_return = false;
        self.body = saved_body;
        // Reclaim everything the protected run left above the entry point and
        // close any upvalues it opened, on both success and failure.
        self.close_upvalues_by_return(mc, snapshot);
        self.stack_count = snapshot;
        result
    }

    /// `t(...)` on a table whose metatable has `__call`: the stack holds `t` and
    /// its `ar` arguments; put the handler below them, so `t` becomes its first
    /// argument, and set `pending_multiret` so the CALL (re-run without moving
    /// `ip`) counts `ar + 1` arguments from the stack. False if `value` has no
    /// handler. Out of line: plain calls never get here.
    #[cold]
    #[inline(never)]
    fn insert_call_handler(&mut self, value: Value<'gc>, ar: u8, arity: u8) -> bool {
        let Some(handler) = call_handler(&value) else { return false };
        if ar == u8::MAX {
            return false;
        }
        self.ensure_stack_for(1);
        let at = self.stack_count - ar as usize - 1;
        for i in (at..self.stack_count).rev() {
            self.stack[i + 1] = self.stack[i];
        }
        self.stack[at] = handler;
        self.stack_count += 1;
        // the CALL reads `arity + (stack_count - base) - 1` arguments
        let from_base = ar as usize + 2 - arity as usize;
        self.pending_multiret = Some(self.stack_count - from_base);
        true
    }

    pub(crate) fn call_protected(
        &mut self,
        mc: &Mutation<'gc>,
        func: Value<'gc>,
        args: &[Value<'gc>],
    ) -> Result<Value<'gc>, SiltError> {
        match func {
            Value::Closure(c) => match self.run_closure(mc, c, args, true) {
                Ok(_) => Ok(std::mem::take(&mut self.raw_result)),
                Err(mut eo) => Err(eo
                    .errors
                    .pop()
                    .map(|t| t.code)
                    .unwrap_or(SiltError::VmRuntimeError)),
            },
            // A native callee can be invoked directly; it still reports errors, which
            // pcall turns into `(false, msg)`.
            Value::NativeFunction(nf) => match nf.f.call(self, mc, args)? {
                NativeReturn::Single(v) => Ok(v),
                NativeReturn::Multi(mut vs) => {
                    Ok(if vs.is_empty() { Value::Nil } else { vs.remove(0) })
                }
            },
            other => match call_handler(&other) {
                Some(handler) => {
                    let mut with_self = Vec::with_capacity(args.len() + 1);
                    with_self.push(other);
                    with_self.extend_from_slice(args);
                    self.call_protected(mc, handler, &with_self)
                }
                None => Err(SiltError::NotCallable(format!("{}", other))),
            },
        }
    }

    /// Call the global function `name` with `params`, from the host. Returns `None`
    /// when the global is nil (so a host can treat optional callbacks like `loop` or
    /// `draw` as `Option`s), otherwise the call's result. The global is looked up on
    /// every call, so scripts that redefine or clear it are always respected. A
    /// non-callable value is an error rather than `None`.
    pub fn call_global<T>(
        &mut self,
        mc: &Mutation<'gc>,
        name: &str,
        params: T,
    ) -> Option<LuaResult>
    where
        T: for<'e> ToLuaMulti<'e>,
    {
        let func = match self.globals.borrow().get_str(name) {
            None | Some(Value::Nil) => return None,
            Some(v) => v.clone(),
        };
        let err = |code: SiltError| ErrorOut {
            errors: vec![ErrorTuple {
                code,
                location: (0, 0),
                end: None,
            }],
            source: Some(name.to_string()),
            source_index: crate::error::SOURCE_INDEX_UNKNOWN,
        };
        let mut args = match params.to_lua_multi(self, mc) {
            Ok(v) => v,
            Err(e) => return Some(Err(err(e))),
        };
        // a table with `__call`: call its handler with the table first
        let func = match call_handler(&func) {
            Some(handler) => {
                args.insert(0, func);
                handler
            }
            None => func,
        };
        // Top-level entry, like `call_fn`: start from an empty stack and leave it
        // empty afterwards whatever the outcome.
        self.stack_count = 0;
        let out = match func {
            Value::Closure(c) => self.run_closure(mc, c, &args, false),
            Value::NativeFunction(nf) => match nf.f.call(self, mc, &args) {
                Ok(_) => Ok(ExVal::Nil),
                Err(e) => Err(err(e)),
            },
            other => Err(err(SiltError::NotCallable(format!("{}", other)))),
        };
        self.stack_count = 0;
        Some(out)
    }

    fn process(
        &mut self,
        ep: &mut Ephemeral<'_, 'gc>,
        frames: Vec<CallFrame<'gc>>,
    ) -> Result<ExVal, ErrorOut> {
        self.depth += 1;
        let out = self.process_loop(ep, frames);
        self.depth -= 1;
        out
    }

    /// Resume a run that paused for collection (`suspended`), finishing it like the
    /// entry point that started it. Returns `Ok(Nil)` if it pauses again.
    pub(crate) fn resume(&mut self, mc: &Mutation<'gc>) -> Result<ExVal, ErrorOut> {
        let Some(frames) = self.suspended.take() else {
            return Ok(ExVal::Nil);
        };
        let mut ep = Ephemeral::new(mc);
        let out = self.process(&mut ep, frames);
        self.finish_run(mc, self.finish, out)
    }

    /// Wrap up a top-level run once it has returned; a paused one is left alone.
    fn finish_run(
        &mut self,
        mc: &Mutation<'gc>,
        finish: Finish,
        out: Result<ExVal, ErrorOut>,
    ) -> Result<ExVal, ErrorOut> {
        if self.suspended.is_some() {
            self.finish = finish;
            return out;
        }
        match finish {
            Finish::Chunk => {
                // Close every upvalue still pointing into the chunk's stack slots — a
                // root local captured by a global function keeps its value instead of
                // aliasing whatever the next chunk puts in that slot — then drop the
                // dead slots so the chunk's locals can be collected.
                self.close_upvalues_by_return(mc, 0);
                self.stack.iter_mut().for_each(|v| *v = Value::Nil);
            }
            // Top-level entry: leave the stack empty for the next call regardless of outcome.
            Finish::Call => self.stack_count = 0,
        }
        out
    }

    /// Is a top-level run paused for collection?
    pub(crate) fn is_suspended(&self) -> bool {
        self.suspended.is_some()
    }

    fn process_loop(
        &mut self,
        ep: &mut Ephemeral<'_, 'gc>,
        mut frames: Vec<CallFrame<'gc>>,
    ) -> Result<ExVal, ErrorOut> {
        let mut frame_count = frames.len() as isize;
        let mut frame = frames.last_mut().unwrap();
        // The running frame's code and ip live here rather than in `frame`, so the
        // dispatch head reads locals instead of fields behind a pointer into
        // `frames`. `frame.ip` is written back before another frame becomes
        // current, and once after the loop for error spans and pausing.
        let mut code = frame.code();
        let mut ip = frame.ip;
        // When the previous instruction was a trailing multiret call (Lua's `f(g())`),
        // this records the stack index where that call's return values begin, so the
        // immediately-following outer CALL can spread them. Consumed (taken) by that CALL.
        // never live across a nested run: it is set and consumed by adjacent instructions
        self.pending_multiret = None;
        // monkey patch for variadic as an argument since CALL op tries to count varibles used
        // body.chunk.print_chunk(None);
        #[cfg(feature = "dev-out")]
        let mut step_count = 0;
        // Only the outermost loop of a `Lua`-driven run may park itself.
        let may_pause = self.yieldable && self.depth == 1;
        // Applies to this loop only, not to loops nested inside it.
        let raw_return = std::mem::take(&mut self.raw_return);
        let mut paused = false;
        // After an allocating instruction: if the collector is owed enough work, step
        // past it, park the frames and return so `Lua::drive` can collect and resume.
        macro_rules! pause_point {
            () => {
                if may_pause
                    && self.pending_multiret.is_none()
                    && ep.mc.metrics().allocation_debt() > YIELD_DEBT
                {
                    ip += 1;
                    paused = true;
                    break Ok(ExVal::Nil);
                }
            };
        }
        let results: Result<ExVal, SiltError> = loop {
            let instruction = &code[ip];

            // devout!("ip: {:p} | {}", self.ip, instruction);

            #[cfg(feature = "dev-out")]
            {
                step_count += 1;
                println!("[ {step_count} ]============");
            }
            devout!(" | {}", instruction);

            // TODO how much faster would it be to order these ops in order of usage, does match hash? probably.
            match instruction {
                OpCode::RETURN(_) | OpCode::RETURN_LOCAL { .. } | OpCode::RETURN_OPEN(_) => {
                    let count: usize = match instruction {
                        OpCode::RETURN(c) => *c as usize,
                        // `return a, f()` / `return a, ...`: the trailing call or
                        // `...` left its values from `base` up; the fixed ones sit below
                        OpCode::RETURN_OPEN(c) => match self.pending_multiret.take() {
                            Some(base) => (*c as usize - 1) + (self.stack_count - base),
                            None => *c as usize,
                        },
                        OpCode::RETURN_LOCAL { index } => {
                            let v = *frame.get_val(&self.stack, *index);
                            self.push(v);
                            1
                        }
                        _ => unreachable!(),
                    };
                    frame_count -= 1;
                    if frame_count <= 0 {
                        // The outermost frame of this run is over (a chunk, or the callee
                        // of call_protected): close the upvalues over its locals while
                        // they are still in place. A chunk-level local captured by a global
                        // function must keep its value rather than alias whatever the next
                        // chunk puts in that slot. Frames below `stack_snapshot` (an
                        // enclosing script under pcall) are still live and stay open.
                        self.close_upvalues_keeping(ep.mc, frame.stack_snapshot);
                        // A multi-value `return a, b` at the root (a script, or a function
                        // run via call_protected) yields its FIRST value, as Lua does when
                        // a single value is wanted — not whatever happens to be on top.
                        let out = match count {
                            // RETURN(0) keeps the long-standing "value left on top"
                            // behaviour (a script ending in a bare call yields that
                            // call's result); callers rely on it.
                            0 | 1 => self.pop(),
                            n => self.pop_offset(n),
                        };
                        // Keep the raw value so a closure returned by the script can be
                        // extracted as a snippet (`ExVal` has no function form).
                        #[cfg(feature = "snippets")]
                        {
                            self.last_return = Some(out.clone());
                        }
                        if raw_return {
                            self.raw_result = out;
                            return Ok(ExVal::Nil);
                        }
                        return Ok(out.into());
                    }

                    devout!(
                        "=========  ask for {} capable of {}",
                        frame.multi_return,
                        count
                    );
                    let multi_return = frame.multi_return;
                    if count <= 1 && multi_return <= 1 {
                        // The common case: at most one value back to a caller that
                        // wants at most one. It lands in the callee's function slot
                        // (the snapshot) directly, with no pop and push. Upvalues
                        // close first, while the slots they alias still hold their
                        // values; the result was copied out before that.
                        let res = if count == 0 {
                            Value::Nil
                        } else {
                            self.stack[self.stack_count - 1]
                        };
                        let snapshot = frame.stack_snapshot;
                        self.close_upvalues_by_return(ep.mc, snapshot);
                        self.stack[snapshot] = res;
                        self.stack_count = snapshot + 1;
                        frames.pop();
                        frame = frames.last_mut().unwrap();
                        code = frame.code();
                        ip = frame.ip;
                    } else if multi_return == crate::code::MULTIRET {
                        // Trailing multiret call (`outer(inner())`): leave ALL `count`
                        // return values on the stack and record where they start so the
                        // immediately-following outer CALL can spread them as arguments.
                        let vres = &self.popn(count);
                        let snapshot = frame.stack_snapshot;
                        self.close_upvalues_by_return(ep.mc, snapshot);
                        self.stack_count = snapshot;
                        frames.pop();
                        frame = frames.last_mut().unwrap();
                        code = frame.code();
                        ip = frame.ip;
                        self.pending_multiret = Some(snapshot);
                        self.pushn(vres, count, false);
                    } else if multi_return > 1 && count > 1 {
                        // TODO seriously stupid to make a Vec and then slice it
                        let vres = &self.popn(count);

                        // TODO this paragraph is a dupe of the one below, i hate this whole logic
                        // segment. Pushing stack values to a new vec, reversing it, then iterating
                        // one by one back on to the stack but further down? Literally wasteful!
                        // so we will rewrite eventually

                        // Truncate to the original function slot (== local_stack for
                        // plain calls, but below it for variadic calls where the
                        // fixed params were copied above the overflow). Deriving it
                        // from the snapshot reclaims that overflow + copies too.
                        let snapshot = frame.stack_snapshot;
                        self.close_upvalues_by_return(ep.mc, snapshot);
                        self.stack_count = snapshot;
                        frames.pop();
                        frame = frames.last_mut().unwrap();
                        code = frame.code();
                        ip = frame.ip;
                        devout!("next instruction {}", code[ip]);
                        #[cfg(feature = "dev-out")]
                        self.print_stack();

                        self.ensure_stack_for(multi_return as usize);
                        self.pushn(vres, multi_return as usize, false);
                    } else {
                        // The function returned 0 or 1 value (count <= 1). Capture it
                        // before truncating the stack; a bare `return` (count 0) yields nil.
                        let res = match count {
                            0 => Value::Nil,
                            1 => self.pop(),
                            _ => self.pop_offset(count),
                        };

                        // Truncate to the original function slot (== local_stack for
                        // plain calls, but below it for variadic calls where the
                        // fixed params were copied above the overflow). Deriving it
                        // from the snapshot reclaims that overflow + copies too.
                        let snapshot = frame.stack_snapshot;
                        self.close_upvalues_by_return(ep.mc, snapshot);
                        self.stack_count = snapshot;
                        frames.pop();
                        frame = frames.last_mut().unwrap();
                        code = frame.code();
                        ip = frame.ip;
                        devout!("next instruction {}", code[ip]);
                        self.push(res);
                        // The caller wanted `multi_return` values (e.g. `local a,b,c = f()`)
                        // but only one was produced — pad the remaining targets with nil so
                        // they aren't left holding stale stack slots.
                        if (multi_return as usize) > 1 {
                            self.push_nils(multi_return as usize - 1);
                        }
                        #[cfg(feature = "dev-out")]
                        self.print_stack();

                        // if frame.need > 1 {
                        //     for _ in 1..frame.need {
                        //         self.push(Value::Nil);
                        //     }
                        // }
                    }

                    // frame.need = 1;

                    // println!("<< {}", self.pop());
                    // match self.pop() {
                    //     Some(v) => return Ok(v),
                    //     None => return Ok(last),
                    // }
                }
                OpCode::CONSTANT { constant } => {
                    fuse_operand!(self, code, ip, Self::get_chunk(frame).get_constant(*constant));
                    let value = Self::get_chunk(frame).get_constant(*constant);
                    self.push(value.clone());
                    // match value {
                    //     Value::Number(f) => self.push(*f),
                    //     Value::Integer(i) => self.push(*i as f64),
                    //     _ => {}
                    // }
                }
                OpCode::DEFINE_GLOBAL { constant } => {
                    // the running function's constants, not the root's: `function c()`
                    // inside `function b()` names `c` in b's constant table
                    let value = Self::get_chunk(frame).get_constant(*constant);
                    if let Value::String(s) = value {
                        let v = self.pop();
                        self.globals.borrow_mut(ep.mc).set(Value::String(*s), v);
                    } else {
                        break Err(SiltError::VmCorruptConstant);
                    }
                }

                // TODO does this need to exist?
                OpCode::SET_GLOBAL { constant } => {
                    let value = Self::get_chunk(frame).get_constant(*constant);
                    // let value = self.body.chunk.get_constant(*constant);
                    // devout!("ident: {}", value);
                    if let Value::String(s) = value {
                        devout!("\"{}\"", s);
                        // Assignment consumes its value (no trailing POP from the
                        // compiler), so pop rather than clone-and-leave.
                        let v = self.pop();
                        self.globals.borrow_mut(ep.mc).set(Value::String(*s), v);
                    } else {
                        // devout!("0SET_GLOBAL: {}", value);
                        #[cfg(feature = "dev-out")]
                        self.body.chunk.print_constants();
                        break Err(SiltError::VmCorruptConstant);
                    }
                }
                OpCode::GET_GLOBAL { constant } => {
                    let value = Self::get_chunk(frame).get_constant(*constant);
                    // devout!("ident: {}", value);
                    // println!(" we have keys {}",self.globals.borrow().list_keys());
                    if let Value::String(_) = value {
                        // look up by the constant itself: `get(&String)` built (and
                        // freed) a fresh String key per read. A read needs no write
                        // barrier, so `borrow`, not `borrow_mut`.
                        let v = self.globals.borrow().get_value(value);
                        self.push(v);
                    } else {
                        break Err(SiltError::VmCorruptConstant);
                    }
                }
                OpCode::SET_LOCAL { index } => {
                    // Assignment consumes its value (the compiler no longer emits a
                    // trailing POP), so pop rather than clone-and-leave.
                    let value = self.pop();
                    frame.set_val(&mut self.stack, *index, value)
                }
                OpCode::GET_LOCAL { index } => {
                    #[cfg(feature = "dev-out")]
                    {
                        println!("before {}", self.stack_count);
                        frame.print_local_stack(&self.stack);
                    }
                    // For variadic functions the frame base already sits past the
                    // variadic range (the fixed params are copied above the
                    // overflow at call time), so locals are addressed uniformly.
                    fuse_operand!(self, code, ip, frame.get_val(&self.stack, *index));
                    let value = frame.get_val(&self.stack, *index).clone();
                    self.push(value);

                    #[cfg(feature = "dev-out")]
                    {
                        println!("after {}", self.stack_count);
                        frame.print_local_stack(&self.stack);
                    }
                    // self.push(frame.stack[*index as usize].clone());
                    // TODO ew cloning, is our cloning optimized yet?
                    // TODO also we should convert from stack to register based so we can use the index as a reference instead
                }
                OpCode::VARARG { is_arg, count } => {
                    // `nextra` = how many variadic overflow values this call actually
                    // received (call arity minus the number of fixed params).
                    let numfixed = frame.proto.varidic_index;
                    let nextra = frame.call_arity.saturating_sub(numfixed);

                    // When spread as a call/return argument we forward every overflow
                    // value; otherwise the compiler tells us how many slots to fill
                    // (e.g. `local a = ...` wants exactly one, padding nils if short).
                    // `return ...` (count MULTIRET): all of them, and the RETURN
                    // counts them from here, as after an open call
                    let open = !*is_arg && *count == crate::code::MULTIRET;
                    let val_count = if *is_arg || open { nextra } else { *count };
                    let take = val_count.min(nextra);
                    if open {
                        self.pending_multiret = Some(self.stack_count);
                    }
                    self.ensure_stack_for(val_count as usize);

                    #[cfg(feature = "dev-out")]
                    {
                        println!("before {}", self.stack_count);
                        frame.print_local_stack(&self.stack);
                    }

                    // The overflow sits below the frame base and we push above the
                    // top, so copy the range out rather than alias the stack.
                    let raw: Vec<Value<'gc>> =
                        frame.get_varargs(&self.stack, nextra)[..take as usize].to_vec();
                    self.pushn(&raw, take as usize, false);
                    if val_count > nextra {
                        // not enough overflow values to satisfy the requested count
                        self.push_nils((val_count - nextra) as usize);
                    }

                    #[cfg(feature = "dev-out")]
                    {
                        println!("after {}", self.stack_count);
                        frame.print_local_stack(&self.stack);
                    }
                }
                OpCode::NEED(_) => {}
                OpCode::DEFINE_LOCAL { constant: _ } => todo!(),
                OpCode::ADD => binary_op_push!(self, ep, frame, frames, frame_count, code, ip, +, Add),
                OpCode::SUB => binary_op_push!(self, ep, frame, frames, frame_count, code, ip, -, Sub),
                OpCode::MULTIPLY => binary_op_push!(self, ep, frame, frames, frame_count, code, ip, *, Mul),
                OpCode::DIVIDE => {
                    let right = self.pop();
                    let left = self.pop();

                    match (left, right) {
                        (Value::Number(left), Value::Number(right)) => {
                            self.push(Value::Number(left / right))
                        }
                        (Value::Integer(left), Value::Integer(right)) => {
                            self.push(Value::Number(left as f64 / right as f64))
                        }
                        (Value::Number(left), Value::Integer(right)) => {
                            self.push(Value::Number(left / right as f64))
                        }
                        (Value::Integer(left), Value::Number(right)) => {
                            self.push(Value::Number(left as f64 / right))
                        }
                        // Component-wise vector division and scalar broadcast (both
                        // vector/scalar and scalar/vector).
                        #[cfg(feature = "vector")]
                        (Value::Number(l), Value::Vec2(r)) => self.push(Value::Vec2(l as f32 / r)),
                        #[cfg(feature = "vector")]
                        (Value::Number(l), Value::Vec3(r)) => self.push(Value::Vec3(l as f32 / r)),
                        #[cfg(feature = "vector")]
                        (Value::Number(l), Value::Vec4(r)) => self.push(Value::Vec4(l as f32 / r)),
                        #[cfg(feature = "vector")]
                        (Value::Integer(l), Value::Vec2(r)) => self.push(Value::Vec2(l as f32 / r)),
                        #[cfg(feature = "vector")]
                        (Value::Integer(l), Value::Vec3(r)) => self.push(Value::Vec3(l as f32 / r)),
                        #[cfg(feature = "vector")]
                        (Value::Integer(l), Value::Vec4(r)) => self.push(Value::Vec4(l as f32 / r)),
                        #[cfg(feature = "vector")]
                        (Value::Vec2(l), Value::Vec2(r)) => self.push(Value::Vec2(l / r)),
                        #[cfg(feature = "vector")]
                        (Value::Vec3(l), Value::Vec3(r)) => self.push(Value::Vec3(l / r)),
                        #[cfg(feature = "vector")]
                        (Value::Vec4(l), Value::Vec4(r)) => self.push(Value::Vec4(l / r)),
                        #[cfg(feature = "vector")]
                        (Value::Vec2(l), Value::Number(r)) => self.push(Value::Vec2(l / r as f32)),
                        #[cfg(feature = "vector")]
                        (Value::Vec3(l), Value::Number(r)) => self.push(Value::Vec3(l / r as f32)),
                        #[cfg(feature = "vector")]
                        (Value::Vec4(l), Value::Number(r)) => self.push(Value::Vec4(l / r as f32)),
                        #[cfg(feature = "vector")]
                        (Value::Vec2(l), Value::Integer(r)) => self.push(Value::Vec2(l / r as f32)),
                        #[cfg(feature = "vector")]
                        (Value::Vec3(l), Value::Integer(r)) => self.push(Value::Vec3(l / r as f32)),
                        #[cfg(feature = "vector")]
                        (Value::Vec4(l), Value::Integer(r)) => self.push(Value::Vec4(l / r as f32)),
                        (Value::Table(table), rr) => {
                            let v = table_meta_op!(
                                self,
                                ep,
                                frame,
                                frames,
                                frame_count,
                                code,
                                ip,
                                table,
                                rr,
                                Div
                            );
                            self.push(v);
                        }
                        (l, r) => {
                            break Err(SiltError::ExpOpValueWithValue(
                                l.to_error(),
                                MetaMethod::Div,
                                r.to_error(),
                            ))
                        }
                    }
                }

                OpCode::MODULUS => {
                    let right = self.pop();
                    let left = self.pop();
                    match (left, right) {
                        (Value::Integer(a), Value::Integer(b)) => {
                            if b == 0 {
                                break Err(SiltError::ExpOpValueWithValue(
                                    Value::Integer(a).to_error(),
                                    MetaMethod::Mod,
                                    Value::Integer(b).to_error(),
                                ));
                            }
                            // Lua's `%` is floored: the result takes the sign of
                            // the divisor (Rust's `%` is truncated toward zero).
                            let r = a % b;
                            let m = if r != 0 && (r < 0) != (b < 0) { r + b } else { r };
                            self.push(Value::Integer(m));
                        }
                        (Value::Number(a), Value::Number(b)) => {
                            self.push(Value::Number(a - (a / b).floor() * b))
                        }
                        (Value::Number(a), Value::Integer(b)) => {
                            let b = b as f64;
                            self.push(Value::Number(a - (a / b).floor() * b))
                        }
                        (Value::Integer(a), Value::Number(b)) => {
                            let a = a as f64;
                            self.push(Value::Number(a - (a / b).floor() * b))
                        }
                        (Value::Table(table), rr) => {
                            let v = table_meta_op!(
                                self, ep, frame, frames, frame_count, code, ip, table, rr, Mod
                            );
                            self.push(v);
                        }
                        (l, r) => {
                            break Err(SiltError::ExpOpValueWithValue(
                                l.to_error(),
                                MetaMethod::Mod,
                                r.to_error(),
                            ))
                        }
                    }
                }
                OpCode::POWER => {
                    // `^` always yields a float, per Lua.
                    let right = self.pop();
                    let left = self.pop();
                    match (left, right) {
                        (Value::Integer(a), Value::Integer(b)) => {
                            self.push(Value::Number((a as f64).powf(b as f64)))
                        }
                        (Value::Number(a), Value::Number(b)) => {
                            self.push(Value::Number(a.powf(b)))
                        }
                        (Value::Number(a), Value::Integer(b)) => {
                            self.push(Value::Number(a.powf(b as f64)))
                        }
                        (Value::Integer(a), Value::Number(b)) => {
                            self.push(Value::Number((a as f64).powf(b)))
                        }
                        (Value::Table(table), rr) => {
                            let v = table_meta_op!(
                                self, ep, frame, frames, frame_count, code, ip, table, rr, Pow
                            );
                            self.push(v);
                        }
                        (l, r) => {
                            break Err(SiltError::ExpOpValueWithValue(
                                l.to_error(),
                                MetaMethod::Pow,
                                r.to_error(),
                            ))
                        }
                    }
                }
                OpCode::FLOOR_DIVIDE => {
                    let right = self.pop();
                    let left = self.pop();
                    match (left, right) {
                        (Value::Integer(a), Value::Integer(b)) => {
                            if b == 0 {
                                break Err(SiltError::ExpOpValueWithValue(
                                    Value::Integer(a).to_error(),
                                    MetaMethod::IDiv,
                                    Value::Integer(b).to_error(),
                                ));
                            }
                            // floored integer division (rounds toward -inf),
                            // consistent with the floored `%` above.
                            let q = a / b;
                            let r = a % b;
                            let q = if r != 0 && (r < 0) != (b < 0) { q - 1 } else { q };
                            self.push(Value::Integer(q));
                        }
                        (Value::Number(a), Value::Number(b)) => {
                            self.push(Value::Number((a / b).floor()))
                        }
                        (Value::Number(a), Value::Integer(b)) => {
                            self.push(Value::Number((a / b as f64).floor()))
                        }
                        (Value::Integer(a), Value::Number(b)) => {
                            self.push(Value::Number((a as f64 / b).floor()))
                        }
                        (Value::Table(table), rr) => {
                            let v = table_meta_op!(
                                self, ep, frame, frames, frame_count, code, ip, table, rr, IDiv
                            );
                            self.push(v);
                        }
                        (l, r) => {
                            break Err(SiltError::ExpOpValueWithValue(
                                l.to_error(),
                                MetaMethod::IDiv,
                                r.to_error(),
                            ))
                        }
                    }
                }
                // Bitwise binary ops. Operands must have an integer representation
                // (Lua); tables are not yet dispatched to __band/etc and error.
                OpCode::BIT_AND
                | OpCode::BIT_OR
                | OpCode::BIT_XOR
                | OpCode::SHIFT_LEFT
                | OpCode::SHIFT_RIGHT => {
                    let r = self.pop();
                    let l = self.pop();
                    match (bit_int(&l), bit_int(&r)) {
                        (Some(a), Some(b)) => {
                            let res = match instruction {
                                OpCode::BIT_AND => a & b,
                                OpCode::BIT_OR => a | b,
                                OpCode::BIT_XOR => a ^ b,
                                OpCode::SHIFT_LEFT => lua_shl(a, b),
                                _ => lua_shr(a, b),
                            };
                            self.push(Value::Integer(res));
                        }
                        (None, _) => break Err(SiltError::ExpInvalidBitwise(l.to_error())),
                        (_, None) => break Err(SiltError::ExpInvalidBitwise(r.to_error())),
                    }
                }
                OpCode::BIT_NOT => {
                    let v = self.pop();
                    match bit_int(&v) {
                        Some(a) => self.push(Value::Integer(!a)),
                        None => break Err(SiltError::ExpInvalidBitwise(v.to_error())),
                    }
                }
                OpCode::DUP_N(n) => {
                    // Duplicate the top `n` values, preserving order: [a,b] -> [a,b,a,b].
                    // After each push the window shifts up by one, so grab(n) keeps
                    // yielding the next original value.
                    for _ in 0..*n {
                        let v = self.grab(*n as usize).clone();
                        self.push(v);
                    }
                }

                OpCode::NEGATE => {
                    match self.peek() {
                        Value::Number(n) => {
                            let f = -n;
                            self.pop();
                            self.push(Value::Number(f))
                        }
                        Value::Integer(i) => {
                            let f = -i;
                            self.pop();
                            self.push(Value::Integer(f))
                        }
                        #[cfg(feature = "vector")]
                        Value::Vec2(v) => {
                            let nv = -*v;
                            self.pop();
                            self.push(Value::Vec2(nv))
                        }
                        #[cfg(feature = "vector")]
                        Value::Vec3(v) => {
                            let nv = -*v;
                            self.pop();
                            self.push(Value::Vec3(nv))
                        }
                        #[cfg(feature = "vector")]
                        Value::Vec4(v) => {
                            let nv = -*v;
                            self.pop();
                            self.push(Value::Vec4(nv))
                        }
                        #[cfg(feature = "vector")]
                        Value::Quat(v) => {
                            let nv = -*v;
                            self.pop();
                            self.push(Value::Quat(nv))
                        }
                        // None => Err(SiltError::EarlyEndOfFile)?,
                        c => break Err(SiltError::ExpInvalidNegation(c.to_error())),
                    }
                    // TODO  test this vs below: unsafe { *ep.ip = -*ep.ip };
                }
                OpCode::NIL => self.push(Value::Nil),
                OpCode::NILS(u) => self.push_nils(*u as usize),
                OpCode::TRUE => self.push(Value::Bool(true)),
                OpCode::FALSE => self.push(Value::Bool(false)),
                OpCode::NOT => {
                    let value = self.pop();
                    self.push(Value::Bool(!Self::is_truthy(&value)));
                }
                OpCode::EQUAL => {
                    compare_fast!(self, code, ip, ==, false);
                    let r = self.pop();
                    let l = self.pop();
                    // Userdata: consult `__eq` when both are userdata of distinct identity;
                    // same object is always equal, and a missing `__eq` means not equal.
                    if let (Value::UserData(a), Value::UserData(b)) = (&l, &r) {
                        let eq = if Gc::ptr_eq(*a, *b) {
                            true
                        } else {
                            let ud = *a;
                            bubble!(self.ud_meta_bool(ep.mc, ud, MetaMethod::Eq, &[l.clone(), r.clone()]))
                                .unwrap_or(false)
                        };
                        self.push(Value::Bool(eq));
                    } else {
                    // Lua only consults `__eq` when both operands are tables that are
                    // not the same object; a missing `__eq` falls back to raw (reference)
                    // equality rather than erroring.
                    let meta_eq = match (&l, &r) {
                        (Value::Table(a), Value::Table(b)) if !Gc::ptr_eq(*a, *b) => {
                            let t = *a;
                            if t.borrow().by_meta_method(MetaMethod::Eq).is_ok() {
                                Some(t)
                            } else {
                                None
                            }
                        }
                        _ => None,
                    };
                    match meta_eq {
                        Some(table) => {
                            let v = table_meta_op!(
                                self, ep, frame, frames, frame_count, code, ip, table, r, Eq
                            );
                            self.push(v);
                        }
                        None => self.push(Value::Bool(Self::is_equal(&l, &r))),
                    }
                    }
                }
                OpCode::NOT_EQUAL => {
                    compare_fast!(self, code, ip, !=, false);
                    let r = self.pop();
                    let l = self.pop();
                    self.push(Value::Bool(!Self::is_equal(&l, &r)));
                }
                OpCode::LESS => {
                    compare_fast!(self, code, ip, <, true);
                    let r = self.pop();
                    let l = self.pop();
                    match (l, r) {
                        (Value::Table(table), rr) => {
                            let v =
                                table_meta_op!(self, ep, frame, frames, frame_count, code, ip, table, rr, Lt);
                            self.push(v);
                        }
                        (Value::UserData(ud), rr) => {
                            match bubble!(self.ud_meta_bool(
                                ep.mc, ud, MetaMethod::Lt, &[Value::UserData(ud), rr.clone()]
                            )) {
                                Some(res) => self.push(Value::Bool(res)),
                                None => self.push(
                                    Value::Bool(bubble!(Self::is_less(&Value::UserData(ud), &rr))),
                                ),
                            }
                        }
                        (l, r) => self.push(Value::Bool(bubble!(Self::is_less(&l, &r)))),
                    }
                }
                OpCode::LESS_EQUAL => {
                    compare_fast!(self, code, ip, <=, true);
                    let r = self.pop();
                    let l = self.pop();
                    match (l, r) {
                        (Value::Table(table), rr) => {
                            let v =
                                table_meta_op!(self, ep, frame, frames, frame_count, code, ip, table, rr, Le);
                            self.push(v);
                        }
                        (Value::UserData(ud), rr) => {
                            match bubble!(self.ud_meta_bool(
                                ep.mc, ud, MetaMethod::Le, &[Value::UserData(ud), rr.clone()]
                            )) {
                                Some(res) => self.push(Value::Bool(res)),
                                None => self.push(
                                    Value::Bool(!bubble!(Self::is_greater(&Value::UserData(ud), &rr))),
                                ),
                            }
                        }
                        (l, r) => {
                            self.push(Value::Bool(!bubble!(Self::is_greater(&l, &r))))
                        }
                    }
                }
                OpCode::GREATER => {
                    compare_fast!(self, code, ip, >, true);
                    let r = self.pop();
                    let l = self.pop();
                    // `l > r` is evaluated as `r < l`, so a table dispatches `__lt`
                    // with operands swapped (matching Lua's comparison rewrite).
                    match (r, l) {
                        (Value::Table(table), ll) => {
                            let v =
                                table_meta_op!(self, ep, frame, frames, frame_count, code, ip, table, ll, Lt);
                            self.push(v);
                        }
                        (Value::UserData(ud), ll) => {
                            match bubble!(self.ud_meta_bool(
                                ep.mc, ud, MetaMethod::Lt, &[Value::UserData(ud), ll.clone()]
                            )) {
                                Some(res) => self.push(Value::Bool(res)),
                                None => self.push(
                                    Value::Bool(bubble!(Self::is_less(&Value::UserData(ud), &ll))),
                                ),
                            }
                        }
                        (rr, ll) => self.push(Value::Bool(bubble!(Self::is_less(&rr, &ll)))),
                    }
                }
                OpCode::GREATER_EQUAL => {
                    compare_fast!(self, code, ip, >=, true);
                    let r = self.pop();
                    let l = self.pop();
                    // `l >= r` is evaluated as `r <= l` → `__le` with swapped operands.
                    match (r, l) {
                        (Value::Table(table), ll) => {
                            let v =
                                table_meta_op!(self, ep, frame, frames, frame_count, code, ip, table, ll, Le);
                            self.push(v);
                        }
                        (Value::UserData(ud), ll) => {
                            match bubble!(self.ud_meta_bool(
                                ep.mc, ud, MetaMethod::Le, &[Value::UserData(ud), ll.clone()]
                            )) {
                                Some(res) => self.push(Value::Bool(res)),
                                None => self.push(
                                    Value::Bool(!bubble!(Self::is_greater(&Value::UserData(ud), &ll))),
                                ),
                            }
                        }
                        (rr, ll) => {
                            self.push(Value::Bool(!bubble!(Self::is_greater(&rr, &ll))))
                        }
                    }
                }
                OpCode::CONCAT => {
                    let r = self.pop();
                    let l = self.pop();
                    match (l, r) {
                        (Value::String(left), Value::String(right)) => {
                            let mut out = String::with_capacity(left.len() + right.len());
                            out.push_str(&left);
                            out.push_str(&right);
                            self.push(Value::String(LuaStr::gc(ep.mc, out)))
                        }
                        // A userdata operand (either side) dispatches its `__concat`
                        // metamethod, with the operands passed in source order. Checked
                        // before the string fallbacks so `str .. ud` also reaches it.
                        (Value::UserData(ud), rr) => {
                            let v = bubble!(crate::userdata::vm_integration::call_meta_method(
                                self,
                                ep.mc,
                                ud,
                                MetaMethod::Concat,
                                &[Value::UserData(ud), rr],
                            ));
                            self.push(v);
                        }
                        (ll, Value::UserData(ud)) => {
                            let v = bubble!(crate::userdata::vm_integration::call_meta_method(
                                self,
                                ep.mc,
                                ud,
                                MetaMethod::Concat,
                                &[ll, Value::UserData(ud)],
                            ));
                            self.push(v);
                        }
                        (Value::String(left), v2) => {
                            self.push(Value::String(LuaStr::gc(ep.mc, format!("{}{}", left, v2))))
                        }
                        // A table operand dispatches to its `__concat` metamethod.
                        (Value::Table(table), rr) => {
                            let v = table_meta_op!(
                                self, ep, frame, frames, frame_count, code, ip, table, rr, Concat
                            );
                            self.push(v);
                        }
                        (v1, Value::String(right)) => {
                            self.push(Value::String(LuaStr::gc(ep.mc, format!("{}{}", v1, right))))
                        }
                        (v1, v2) => self.push(Value::String(LuaStr::gc(ep.mc, format!("{}{}", v1, v2)))),
                    }
                    pause_point!();
                }

                OpCode::LITERAL {
                    dest: _,
                    literal: _,
                } => {}
                OpCode::POP => {
                    self.pop(); //  last =
                }

                OpCode::POPS(n) => self.popn_drop(*n), //TODO here's that 255 local limit again

                OpCode::CLOSE_UPVALUES(n) => {
                    self.close_n_upvalues(ep, *n);
                }

                OpCode::GOTO_IF_FALSE(offset) => {
                    let value = self.peek();
                    // println!("GOTO_IF_FALSE: {}", value);
                    if !Self::is_truthy(value) {
                        ip += *offset as usize;
                    }
                }

                OpCode::POP_AND_GOTO_IF_FALSE(offset) => {
                    let value = &self.pop();
                    // println!("GOTO_IF_FALSE: {}", value);
                    if !Self::is_truthy(value) {
                        ip += *offset as usize;
                    }
                }
                OpCode::GOTO_IF_TRUE(offset) => {
                    let value = self.peek();
                    if Self::is_truthy(value) {
                        ip += *offset as usize;
                    }
                }
                OpCode::FORWARD(offset) => {
                    ip += *offset as usize;
                }
                OpCode::REWIND(offset) => {
                    ip -= *offset as usize;
                }

                OpCode::FOR_NUMERIC(skip) => {
                    // Stack layout: [iterator, limit, step] with step on top. The
                    // loop-continue test depends on the step's sign: ascending ends
                    // once iterator > limit, descending once iterator < limit.
                    let top = self.stack_count;
                    let iterator = &self.stack[top - 3];
                    let compare = &self.stack[top - 2];
                    let step = &self.stack[top - 1];
                    let descending = match step {
                        Value::Integer(i) => *i < 0,
                        Value::Number(n) => *n < 0.0,
                        _ => false,
                    };
                    let done = if descending {
                        bubble!(Self::is_less(iterator, compare))
                    } else {
                        bubble!(Self::is_greater(iterator, compare))
                    };
                    if done {
                        ip += *skip as usize;
                    } else {
                        let it = iterator.clone();
                        self.push(it);
                    }
                }
                OpCode::FORLOOP(rewind, pop) => {
                    self.stack_count -= *pop as usize;
                    // Loop tail: the loop variable has already been popped, so the
                    // stack top is [iterator, limit, step] again. Increment the
                    // iterator by the step, re-test the bound, and either push the
                    // new loop variable and jump back to the body, or fall through.
                    let top = self.stack_count;
                    // Integer loops, the common case: step and test inline instead of
                    // through `increment` and `is_greater`. Overflow ends the loop,
                    // like Lua 5.4.
                    if let [Value::Integer(i), Value::Integer(limit), Value::Integer(step)] =
                        self.stack[top - 3..top]
                    {
                        match i.checked_add(step) {
                            Some(n) if (if step < 0 { n >= limit } else { n <= limit }) => {
                                self.stack[top - 3] = Value::Integer(n);
                                self.push(Value::Integer(n));
                                ip -= *rewind as usize;
                            }
                            _ => {}
                        }
                    } else {
                        let step = self.stack[top - 1].clone();
                        let descending = match step {
                            Value::Integer(i) => i < 0,
                            Value::Number(n) => n < 0.0,
                            _ => false,
                        };
                        bubble!(self.stack[top - 3].increment(&step));
                        let iterator = &self.stack[top - 3];
                        let compare = &self.stack[top - 2];
                        let done = if descending {
                            bubble!(Self::is_less(iterator, compare))
                        } else {
                            bubble!(Self::is_greater(iterator, compare))
                        };
                        if !done {
                            let it = iterator.clone();
                            self.push(it);
                            ip -= *rewind as usize;
                        }
                    }
                }
                OpCode::INCREMENT { index } => {
                    // The step is on top; the local being stepped is a different
                    // slot, so split the borrow with a copy of the step.
                    let step = self.peek().clone();
                    let value = frame.get_val_mut(&mut self.stack, *index);
                    bubble!(value.increment(&step));
                }

                OpCode::FOR_GENERIC { count, exit } => {
                    // The top three stack values are the iterator triple
                    // (iterator f, state s, control). Call f(s, control).
                    let top = self.stack_count;
                    let f_val = self.stack[top - 3].clone();
                    let s = self.stack[top - 2].clone();
                    let control = self.stack[top - 1].clone();
                    let results = match &f_val {
                        Value::NativeFunction(nf) => {
                            match bubble!(nf.f.call(self, ep.mc, &[s, control])) {
                                NativeReturn::Single(v) => vec![v],
                                NativeReturn::Multi(vals) => vals,
                            }
                        }
                        _ => {
                            break Err(SiltError::Custom(
                                "'for' iterator must be a function (custom closures not yet supported)"
                                    .into(),
                            ))
                        }
                    };
                    let first = results.first().cloned().unwrap_or(Value::Nil);
                    if matches!(first, Value::Nil) {
                        ip += *exit as usize;
                    } else {
                        // advance the control variable, then push the loop vars
                        *self.peek_mut() = first;
                        for i in 0..*count {
                            let v = results.get(i as usize).cloned().unwrap_or(Value::Nil);
                            self.push(v);
                        }
                    }
                }

                OpCode::CLOSURE { constant } => {
                    let value = Self::get_chunk(&frame).get_constant(*constant);
                    devout!(" | => {}", value);
                    if let Value::Function(f) = value {
                        //     // f.upvalue_count
                        //     let mut closure =
                        //         Closure::new(f.clone(), Vec::with_capacity(f.upvalue_count as usize));
                        //     // let reserved_value = self.reserve();
                        //     if f.upvalue_count >= 0 {
                        //         let next_instruction = frame.get_next_n_codes(f.upvalue_count as usize);
                        //         for i in 0..f.upvalue_count {
                        //             devout!(" | {}", next_instruction[i as usize]);
                        //             if let OpCode::REGISTER_UPVALUE { index, neighboring } =
                        //                 next_instruction[i as usize]
                        //             {
                        //                 closure.upvalues.push(if neighboring {
                        //                     // insert at i
                        //                     self.capture_upvalue(ep, index, frame)
                        //                     // closure.upvalues.insert(
                        //                     //     i as usize,
                        //                     //     frame.function.upvalues[index as usize].clone(),
                        //                     // );
                        //                     // *slots.add(index) ?
                        //                 } else {
                        //                     frame.function.upvalues[index as usize].clone()
                        //                 });
                        //             } else {
                        //                 println!(
                        //                     "next instruction is not CLOSE_UPVALUE {}",
                        //                     next_instruction[i as usize]
                        //                 );
                        //                 unreachable!()
                        //             }
                        //         }
                        //
                        //         self.push(Value::Closure(Gc::new(ep.mc, closure)));
                        //     } else {
                        //         // devout!("closure is of type {}", closure.function.function.name);
                        //         return Err(SiltError::VmRuntimeError);
                        //     }
                        //     frame.shift(f.upvalue_count as usize);
                        // }

                        // reads the upvalue codes after ip from the frame, and steps past them
                        let f = *f;
                        frame.ip = ip;
                        let r = FunctionObject::push_closure(f, self, frame, ep);
                        ip = frame.ip;
                        bubble!(r);
                    }
                    pause_point!();
                }

                OpCode::GET_UPVALUE { index } => {
                    let value = frame.function.upvalues[*index as usize]
                        .borrow()
                        .copy_value(&self.stack);

                    #[cfg(feature = "dev-out")]
                    {
                        frame.print_local_stack(&self.stack);
                        frame.function.print_upvalues();
                    }

                    devout!("GET_UPVALUE: {}", value);
                    self.push(value);
                }
                OpCode::SET_UPVALUE { index } => {
                    // Assignment consumes its value (no trailing POP from the compiler).
                    let value = self.pop();
                    frame.function.upvalues[*index as usize]
                        .borrow_mut(ep.mc)
                        .set_value(&mut self.stack, value);
                }

                OpCode::CALL(..) | OpCode::TAILCALL(..) => {
                    // TAILCALL compiles with multi 0; for a closure callee it
                    // inherits the current frame's multi_return below.
                    let (arity, multi, variadic, tail) = match instruction {
                        OpCode::CALL(a, m, v) => (*a, *m, *v, false),
                        OpCode::TAILCALL(a, v) => (*a, crate::code::MULTIRET, *v, true),
                        _ => unreachable!(),
                    };
                    // Resolve the true argument count. When the call spreads `...`
                    // the trailing arg expands to the caller's variadic overflow, so
                    // the compile-time count (which counts `...` as a single arg) is
                    // adjusted by the caller's own overflow.
                    let ar = if let Some(base) = self.pending_multiret.take() {
                        // The trailing argument was a multiret call that left its values
                        // from `base` upward. The real arg count is the fixed args
                        // (arity - 1, the trailing call counted as one) plus however many
                        // values it produced (stack_count - base). Frames record the
                        // count in a byte.
                        let n = (arity as usize + (self.stack_count - base)) - 1;
                        match u8::try_from(n) {
                            Ok(n) => n,
                            Err(_) => break Err(too_many_arguments(n)),
                        }
                    } else if variadic {
                        (arity - 1) + (frame.call_arity - frame.proto.varidic_index)
                    } else {
                        arity
                    };
                    let value = self.peekn(ar);
                    devout!(" | -> {}", value);
                    match value {
                        Value::Closure(c) => {
                            // the caller resumes here when the callee returns
                            frame.ip = ip;
                            if self.stack_count > MAX_STACK {
                                break Err(SiltError::StackOverflow);
                            }
                            let cc = *c;
                            let multi = if tail {
                                // Tail call: this frame is finished. Close its upvalues
                                // (closures built for the args may alias its locals),
                                // slide `[f, args]` down onto its base, drop the frame;
                                // the callee answers to our caller with our multi_return.
                                let snapshot = frame.stack_snapshot;
                                let want = frame.multi_return;
                                self.close_upvalues_by_return(ep.mc, snapshot);
                                let func_idx = self.stack_count - ar as usize - 1;
                                for i in 0..=(ar as usize) {
                                    let v = take(&mut self.stack[func_idx + i]);
                                    self.stack[snapshot + i] = v;
                                }
                                self.stack_count = snapshot + ar as usize + 1;
                                frames.pop();
                                frame_count -= 1;
                                want
                            } else {
                                multi
                            };
                            // Lua fills parameters the caller left out with nil. Without
                            // this a short call left those slots as whatever was on the
                            // stack above the args, so the callee read stale values, and
                            // a later push (e.g. a nested call's function) showed up as
                            // the "missing" parameter.
                            let variadic = cc.is_variadic();
                            let fixed = if variadic { cc.get_variadic() } else { cc.get_arity() };
                            let mut ar = ar;
                            if ar != fixed {
                                while ar < fixed {
                                    self.push(Value::Nil);
                                    ar += 1;
                                }
                                // A fixed-arity callee drops extra args, as in Lua. Left
                                // on the stack they sat where the body's first locals
                                // belong, so `local a` read the first extra arg instead.
                                if !variadic && ar > fixed {
                                    self.stack_count -= (ar - fixed) as usize;
                                    ar = fixed;
                                }
                            }
                            if variadic {
                                // Lua-style variadic adjust: the overflow args stay
                                // where they are and we copy the function slot plus
                                // the fixed params *above* them. The new frame base
                                // begins just past the variadic range so body locals
                                // address contiguously and the overflow is reachable
                                // below the base via CallFrame::get_varargs.
                                let total = ar as usize;
                                let numfixed = cc.get_variadic() as usize;
                                let snapshot = self.stack_count - total - 1;
                                // original function slot, start of the copy source
                                let func_idx = snapshot;
                                // copies land at the current top -> this is the new base
                                let frame_top = self.stack_count;
                                self.ensure_stack();
                                for i in 0..=numfixed {
                                    let v = self.stack[func_idx + i].clone();
                                    self.push(v);
                                }
                                let mut new_frame = CallFrame::new(cc, snapshot, ar, multi);
                                new_frame.base = frame_top;
                                frames.push(new_frame);
                                frame = frames.last_mut().unwrap();
                                code = frame.code();
                                ip = frame.ip;
                            } else {
                                let frame_top = self.stack_count - (ar as usize) - 1;
                                self.ensure_stack();
                                let mut new_frame = CallFrame::new(cc, frame_top, ar, multi);
                                new_frame.base = frame_top;
                                frames.push(new_frame);
                                frame = frames.last_mut().unwrap();
                                code = frame.code();
                                ip = frame.ip;
                            }
                            frame_count += 1;
                        }
                        Value::Function(_func) => {
                            // let frame_top =
                            //     unsafe { ep.ip.sub((*param_count as usize) + 1) };
                            // let new_frame = CallFrame::new(
                            //     func.clone(),
                            //     self.stack_count - (*param_count as usize) - 1,
                            // );
                            // frames.push(new_frame);
                            // frame = frames.last_mut().unwrap();

                            // frame.local_stack = frame_top;
                            // devout!("top of frame stack {}", unsafe { &*frame.local_stack });
                            // frame_count += 1;

                            // devout!("current stack count {}", frame.stack_snapshot);
                            // frame.ip = f.chunk.code.as_ptr();
                            // // frame.stack.resize(256, Value::Nil); // TODO
                            // self.push(Value::Function(f.clone())); // TODO this needs to store the function object itself somehow, RC?
                        }
                        Value::NativeFunction(_) => {
                            // Move `fn + args` off the stack into a REUSED scratch buffer
                            // (resolved arity `ar` so spread `...` pops the real count).
                            // `mem::take` lifts it out of `self` so the native call can
                            // hold `&mut VM` without aliasing it; moving (not cloning)
                            // avoids String/Gc clones. No per-call heap allocation.
                            let n = (ar + 1) as usize;
                            let mut scratch = std::mem::take(&mut self.arg_scratch);
                            scratch.clear();
                            let start = self.stack_count - n;
                            scratch.extend(self.stack[start..self.stack_count].iter_mut().map(take));
                            self.stack_count = start;

                            // scratch[0] is the function, scratch[1..] the args. Copy the
                            // Gc (Copy) out so no borrow of `scratch` is held across the
                            // call, letting us restore the buffer afterward.
                            let f_gc = match &scratch[0] {
                                Value::NativeFunction(f) => *f,
                                _ => unreachable!(),
                            };
                            {
                                let caller = self.native_caller.replace((frame.proto, ip));
                                let res = f_gc.f.call(self, ep.mc, &scratch[1..]);
                                self.native_caller = caller;
                                self.arg_scratch = scratch; // restore buffer for reuse
                                let res = bubble!(res);
                                // A native in trailing multiret position leaves ALL its
                                // values and records where they start (like a Lua multiret
                                // call), so the enclosing CALL can spread them.
                                let multiret = multi == crate::code::MULTIRET;
                                let base = self.stack_count;
                                match res {
                                    NativeReturn::Single(v) => {
                                        self.push(v);
                                        if multiret {
                                            self.pending_multiret = Some(base);
                                        }
                                    }
                                    NativeReturn::Multi(vals) => {
                                        let n = vals.len();
                                        self.ensure_stack_for(n.max(multi as usize));
                                        for v in vals {
                                            self.push(v);
                                        }
                                        if multiret {
                                            self.pending_multiret = Some(base);
                                        } else {
                                            // adjust to the caller's wanted count
                                            // (`multi`): >1 keeps that many (nil-padded),
                                            // else just one.
                                            let want = if multi > 1 { multi as usize } else { 1 };
                                            if n < want {
                                                for _ in 0..(want - n) {
                                                    self.push(Value::Nil);
                                                }
                                            } else {
                                                for _ in 0..(n - want) {
                                                    self.pop();
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            pause_point!();
                        }
                        _ => {
                            // a table with `__call`: run this CALL again on its handler
                            let callee = *value;
                            if self.insert_call_handler(callee, ar, arity) {
                                continue;
                            }
                            break Err(SiltError::NotCallable(format!("Value: {}", callee)));
                        }
                    }
                }

                OpCode::PRINT => {
                    println!("<<<<<< {} >>>>>>>", self.pop());
                }
                OpCode::META(_) => todo!(),
                OpCode::REGISTER_UPVALUE {
                    index: _,
                    neighboring: _,
                } => unreachable!(),
                OpCode::LENGTH => {
                    let value = self.pop();
                    match value {
                        Value::String(s) => self.push(Value::Integer(s.len() as i64)),
                        Value::Table(t) => self.push(Value::Integer(t.borrow().len() as i64)),
                        _ => break Err(SiltError::ExpInvalidLength(value.to_error())),
                    }
                }
                OpCode::NEW_TABLE => {
                    // a constructor keeps up to TABLE_FLUSH values pending per
                    // level, so nested ones can outrun the headroom a call left
                    self.ensure_stack();
                    self.push(self.new_table(ep.mc));
                    *self.table_counter.borrow_mut() += 1;
                    pause_point!();
                }
                OpCode::TABLE_INSERT { offset } => {
                    if let Err(e) = self.insert_immediate_table(ep, *offset) {
                        break Err(e);
                    }
                }
                OpCode::TABLE_BUILD { count, variadic } => {
                    // Same resolution as a variadic CALL: the trailing `...`
                    // expanded to this frame's overflow at run time.
                    let n = if let Some(base) = self.pending_multiret.take() {
                        // `{a, f()}`: the trailing call left its results from `base` up
                        (*count as usize - 1) + (self.stack_count - base)
                    } else if *variadic {
                        (*count as usize - 1)
                            + (frame.call_arity - frame.proto.varidic_index) as usize
                    } else {
                        *count as usize
                    };
                    if let Err(e) = self.build_table(ep, n) {
                        break Err(e);
                    }
                    pause_point!();
                }
                OpCode::TABLE_SET { depth } => {
                    let value = self.pop();
                    // The common single-key forms skip `operate_table`'s chain walk.
                    if *depth == 1 {
                        // `t.k = v` / `t[k] = v` on a table with no metatable (so no
                        // `__newindex` to consult): store, then drop [t, key].
                        if let Value::Table(t) = self.stack[self.stack_count - 2] {
                            if !t.borrow().has_metatable() {
                                let key = take(&mut self.stack[self.stack_count - 1]);
                                t.borrow_mut(ep.mc).set(key, value);
                                self.stack_count -= 2;
                                self.stack[self.stack_count] = Value::Nil;
                                ip += 1;
                                continue;
                            }
                        }
                        // `ud.field = v`: straight to the setter, then drop [ud, key].
                        if let Value::UserData(ud) = self.stack[self.stack_count - 2] {
                            let key = self.stack[self.stack_count - 1];
                            if let Err(e) = crate::userdata::vm_integration::set_field_key(
                                self,
                                &self.userdata_registry,
                                ep.mc,
                                &ud.borrow(),
                                &key,
                                value,
                            ) {
                                break Err(e);
                            }
                            self.stack_count -= 2;
                            self.stack[self.stack_count] = Value::Nil;
                            self.stack[self.stack_count + 1] = Value::Nil;
                            ip += 1;
                            continue;
                        }
                    }
                    bubble!(match self.grab(*depth as usize + 1) {
                        // operate_table walks tables and userdata alike and pops
                        // the receiver + its `depth` keys, keeping the stack in
                        // step with the compiler's fixed local slots.
                        Value::Table(_) | Value::UserData(_) => {
                            self.operate_table(ep, *depth, Some(value))
                        }
                        // read-only; operate_table names the field in its error
                        v if is_vector(v) => self.operate_table(ep, *depth, Some(value)),
                        // Same message as TABLE_GET on a non-table receiver.
                        other => Err(SiltError::VmNonTableOperations(other.to_error())),
                    });
                }
                // OpCode::TABLE_SET_BY_CONSTANT { constant } => {
                //     let value = self.pop();
                //     let key = Self::get_chunk(&frame).get_constant(*constant);
                //     let table = self.peek_mut();
                //     if let Value::Table(t) = table {
                //         // TODO can we pre-hash this to avoid a clone?
                //         t.borrow_mut().insert(key.clone(), value);
                //     } else {
                //         return Err(SiltError::VmNonTableOperations(table.to_error()));
                //     }
                // }
                OpCode::METHOD_GET { constant } => {
                    // `obj:method(...)` — the receiver is already on top of the
                    // stack (any expression: variable, t.a.b chain, call result).
                    // Look up the method and leave [method, receiver] so the
                    // receiver is passed as the implicit `self` first argument.
                    let key = Self::get_chunk(&frame).get_constant(*constant);
                    let receiver = self.peek().clone();
                    let method = match &receiver {
                        Value::Table(t) => match self.meta_index_get(ep.mc, *t, &key) {
                            Ok(v) => v,
                            Err(e) => break Err(e),
                        },
                        // Strings dispatch methods through the `string` library
                        // (Lua's string metatable: `("x"):upper()` == string.upper("x")).
                        Value::String(_) => match self.string_lib {
                            Value::Table(t) => t.borrow().get_value(&key),
                            _ => Value::Nil,
                        },
                        // Vectors dispatch methods through the `vec` library,
                        // exactly like strings: `v:length()` == vec.length(v).
                        #[cfg(feature = "vector")]
                        Value::Vec2(_) | Value::Vec3(_) | Value::Vec4(_) | Value::Quat(_) => {
                            match self.vec_lib {
                                Value::Table(t) => t.borrow().get_value(&key),
                                _ => Value::Nil,
                            }
                        }
                        // `ud:method(...)` — resolve the method off the userdata's
                        // registry (same lookup as `ud.method`), leaving [method,
                        // receiver] so the userdata is passed as the implicit `self`.
                        Value::UserData(ud) => {
                            match crate::userdata::vm_integration::get_field_key(
                                self,
                                &self.userdata_registry,
                                ep.mc,
                                &ud.borrow(),
                                &key,
                            ) {
                                Ok(v) => v,
                                Err(e) => break Err(e),
                            }
                        }
                        _ => break Err(SiltError::VmNonTableOperations(receiver.to_error())),
                    };
                    *self.peek_mut() = method;
                    self.push(receiver);
                }
                OpCode::TABLE_GET { depth } => {
                    let u = *depth as usize + 1;
                    let table_point = self.stack_count - u;

                    match &self.stack[table_point] {
                        // `ud.field`: straight to the getter; the value replaces the
                        // receiver and the key slot is dropped.
                        Value::UserData(ud) if *depth == 1 => {
                            match crate::userdata::vm_integration::get_field_key(
                                self,
                                &self.userdata_registry,
                                ep.mc,
                                &ud.borrow(),
                                &self.stack[table_point + 1],
                            ) {
                                Ok(v) => {
                                    self.stack_count = table_point + 1;
                                    self.stack[table_point] = v;
                                    self.stack[table_point + 1] = Value::Nil;
                                }
                                Err(e) => break Err(e),
                            }
                        }
                        Value::Table(_) | Value::UserData(_) => {
                            // `t.k` / `t[k]` that hits, or misses on a table with no
                            // metatable: the value replaces the receiver in place.
                            if *depth == 1 {
                                if let Value::Table(t) = self.stack[table_point] {
                                    let found = {
                                        let tb = t.borrow();
                                        let raw = tb.get_value(&self.stack[table_point + 1]);
                                        if !matches!(raw, Value::Nil) || !tb.has_metatable() {
                                            Some(raw)
                                        } else {
                                            None
                                        }
                                    };
                                    if let Some(v) = found {
                                        self.stack_count = table_point + 1;
                                        self.stack[table_point] = v;
                                        self.stack[table_point + 1] = Value::Nil;
                                        ip += 1;
                                        continue;
                                    }
                                }
                            }
                            match self.operate_table(ep, *depth, None) {
                                Ok(_) => {}
                                Err(e) => break Err(e),
                            }
                        }
                        // Vector field access `.x/.y/.z/.w` → the component as a number.
                        // Mirrors the userdata write-back: collapse [vec, key] into the
                        // single component value at the receiver slot.
                        // A longer chain (`v.x.y`) goes through operate_table, which
                        // reports indexing the component.
                        #[cfg(feature = "vector")]
                        v @ (Value::Vec2(_) | Value::Vec3(_) | Value::Vec4(_) | Value::Quat(_))
                            if *depth == 1 =>
                        {
                            match vector_field(v, &self.stack[table_point + 1]) {
                                Ok(c) => {
                                    self.stack_count = table_point + 1;
                                    self.stack[table_point] = c;
                                }
                                Err(e) => break Err(e),
                            }
                        }
                        #[cfg(feature = "vector")]
                        Value::Vec2(_) | Value::Vec3(_) | Value::Vec4(_) | Value::Quat(_) => {
                            if let Err(e) = self.operate_table(ep, *depth, None) {
                                break Err(e);
                            }
                        }
                        other => break Err(SiltError::VmNonTableOperations(other.to_error())),
                    }
                }
                OpCode::TABLE_GET_FROM { index: _ } => {
                    // let key = self.pop();

                    // let table = frame.get_val_mut(*index);
                    // if let Value::Table(t) = table {
                    //     let v = t.rorrow().get_value(&key);
                    //     self.push(v);
                    // } else {
                    //     return Err(SiltError::VmNonTableOperations(table.to_error()));
                    // }
                    todo!("TABLE_GET_FROM")
                }

                // `recv.name`: the receiver on top becomes its field. One
                // dispatch where CONSTANT + TABLE_GET took two.
                OpCode::TABLE_GET_BY_CONSTANT { constant } => {
                    let key = *Self::get_chunk(&frame).get_constant(*constant);
                    match *self.peek() {
                        Value::Table(t) => match self.meta_index_get(ep.mc, t, &key) {
                            Ok(v) => *self.peek_mut() = v,
                            Err(e) => break Err(e),
                        },
                        #[cfg(feature = "vector")]
                        v @ (Value::Vec2(_) | Value::Vec3(_) | Value::Vec4(_)) => {
                            match vector_field(&v, &key) {
                                Ok(c) => *self.peek_mut() = c,
                                Err(e) => break Err(e),
                            }
                        }
                        // userdata, and the errors: the general path
                        _ => {
                            if let Err(e) = self.get_field_slow(ep, key) {
                                break Err(e);
                            }
                        }
                    }
                }
            }
            ip += 1;
            //stack
            #[cfg(feature = "dev-out")]
            {
                self.print_stack();
                println!("--------------------------------------");
            }
        };
        frame.ip = ip;
        if paused {
            self.suspended = Some(frames);
            return Ok(ExVal::Nil);
        }
        match results {
            Ok(o) => Ok(o),
            Err(e) => {
                let (start, end) = frame.current_span();
                let t = ErrorTuple {
                    code: e,
                    location: start,
                    end: Some(end),
                };
                // The frame that faulted carries the source index of the code it was
                // compiled from (a nested closure keeps its defining source's index,
                // not the caller's). Copy it out before `frames` is borrowed again.
                let faulted_source_index = frame.proto.source_index;
                let stack = frames
                    .iter()
                    .map(|f| f.function.function.name.as_deref().unwrap_or("~"))
                    .collect::<Vec<&str>>()
                    .join("::");
                // let source = frame.function.function.name.clone();
                // let e = source.clone().unwrap_or("unknown".to_string());

                Err(ErrorOut {
                    errors: vec![t],
                    source: Some(stack),
                    source_index: faulted_source_index,
                })
            }
        }
    }

    // TODO is having a default empty chunk cheaper?
    /** We're operating on the assumption a chunk is always present when using this */
    #[inline]
    fn get_chunk<'a>(frame: &'a CallFrame<'gc>) -> &'a crate::chunk::Chunk<'gc> {
        // Route through the effective prototype so a hot-swapped body's code and
        // constants are used (stage 2). `proto` equals the closure's prototype
        // unless a redirect is set.
        &frame.proto.chunk
    }

    // pub fn reset_stack(&mut self) {
    //     // TODO we probably dont even need to clear the stack, just reset the stack_top
    //     // self.stack.clear();
    //     // set to 0 index of stack
    //     ep.ip = unsafe { self.stack.as_mut_ptr() };
    // }

    #[inline]
    pub(crate) fn is_truthy(v: &Value) -> bool {
        match v {
            Value::Bool(b) => *b,
            Value::Nil => false,
            _ => true,
        }
    }

    fn is_equal(l: &Value<'gc>, r: &Value<'gc>) -> bool {
        match (l, r) {
            (Value::Number(left), Value::Number(right)) => left == right,
            (Value::Integer(left), Value::Integer(right)) => left == right,
            (Value::Number(left), Value::Integer(right)) => *left == *right as f64,
            (Value::Integer(left), Value::Number(right)) => *left as f64 == *right,
            (Value::String(left), Value::String(right)) => Gc::ptr_eq(*left, *right) || **left == **right,
            (Value::Bool(left), Value::Bool(right)) => left == right,
            (Value::Nil, Value::Nil) => true,
            (Value::Infinity(left), Value::Infinity(right)) => left == right,
            // Reference types compare by identity (same allocation).
            (Value::Table(a), Value::Table(b)) => Gc::ptr_eq(*a, *b),
            (Value::Closure(a), Value::Closure(b)) => Gc::ptr_eq(*a, *b),
            (Value::Function(a), Value::Function(b)) => Gc::ptr_eq(*a, *b),
            (Value::UserData(a), Value::UserData(b)) => Gc::ptr_eq(*a, *b),
            // Vectors compare by value (component-wise), unlike other reference-ish types.
            #[cfg(feature = "vector")]
            (Value::Vec2(a), Value::Vec2(b)) => a == b,
            #[cfg(feature = "vector")]
            (Value::Vec3(a), Value::Vec3(b)) => a == b,
            #[cfg(feature = "vector")]
            (Value::Vec4(a), Value::Vec4(b)) => a == b,
            #[cfg(feature = "vector")]
            (Value::Quat(a), Value::Quat(b)) => a == b,
            (_, _) => false,
        }
    }

    #[inline]
    pub(crate) fn is_less(l: &Value, r: &Value) -> Result<bool, SiltError> {
        Ok(match (l, r) {
            (Value::Number(left), Value::Number(right)) => left < right,
            (Value::Integer(left), Value::Integer(right)) => left < right,
            (Value::Number(left), Value::Integer(right)) => *left < *right as f64,
            (Value::Integer(left), Value::Number(right)) => (*left as f64) < (*right),
            // strings compare lexicographically by byte order (Lua's default)
            (Value::String(left), Value::String(right)) => left.as_str() < right.as_str(),
            (Value::Infinity(left), Value::Infinity(right)) => left != right && *left,
            (_, _) => Err(SiltError::ExpOpValueWithValue(
                l.to_error(),
                MetaMethod::Lt,
                r.to_error(),
            ))?,
        })
    }

    #[inline]
    fn is_greater(l: &Value, r: &Value) -> Result<bool, SiltError> {
        Ok(match (l, r) {
            (Value::Number(left), Value::Number(right)) => left > right,
            (Value::Integer(left), Value::Integer(right)) => {
                // println!(" is {} > {}", left, right);
                left > right
            }
            (Value::Number(left), Value::Integer(right)) => *left > *right as f64,
            (Value::Integer(left), Value::Number(right)) => (*left as f64) > (*right),
            (Value::String(left), Value::String(right)) => left.as_str() > right.as_str(),
            (Value::Infinity(left), Value::Infinity(right)) => left != right && !*left,
            (_, _) => Err(SiltError::ExpOpValueWithValue(
                l.to_error(),
                MetaMethod::Gt,
                r.to_error(),
            ))?,
        })
    }

    // /** unsafe as hell, we're relying on compiler*/
    // fn read_string(&mut self, constant: u8) -> String {
    //     let value = self.get_chunk().get_constant(constant);
    //     if let Value::String(s) = value {
    //         return s.to_string();
    //     } else {
    //         unreachable!("Only strings can be identifiers")
    //     }
    // }

    // fn call(
    //     &'gc self,
    //     // ep: &mut Ephemeral<'_, 'gc>,
    //     function: &'gc Gc<Closure<'gc>>,
    //     param_count: u8,
    // ) -> CallFrame<'gc> {
    //     // let frame_top = unsafe { ep.ip.sub((param_count as usize) + 1) };
    //     let new_frame = CallFrame::new(
    //         function.clone(),
    //         self.stack_count - (param_count as usize) - 1,
    //     );
    //     new_frame
    // }

    /// call a previously stored function by it's index with optional parameters
    pub fn call_fn<T>(
        &mut self,
        mc: &Mutation<'gc>,
        name: Option<&str>,
        u: usize,
        params: T,
    ) -> LuaResult
    where
        T: for<'e> ToLuaMulti<'e>,
    {
        let source = name.map(|o| o.to_string());

        let res = match params.to_lua_multi(self, mc) {
            Ok(v) => v,
            Err(e) => {
                return Err(ErrorOut {
                    errors: vec![ErrorTuple {
                        code: e,
                        location: (0, 0),
                        end: None,
                    }],
                    source,
                    source_index: crate::error::SOURCE_INDEX_UNKNOWN,
                })
            }
        };

        let obj = match self.external_functions.get(u) {
            Some(f) => *f,
            None => {
                return Err(ErrorOut {
                    errors: vec![ErrorTuple {
                        code: SiltError::Unknown,
                        location: (0, 0),
                        end: None,
                    }],
                    source,
                    source_index: crate::error::SOURCE_INDEX_UNKNOWN,
                })
            }
        };

        // A loaded chunk is a vararg function, so runtime args arrive as `...`. Lay
        // them out like a variadic call: the args occupy the vararg region BELOW the
        // frame base, and the function value sits at the frame base (local_stack[0]).
        // `frame.call_arity = n` (with the chunk's varidic_index 0) is what makes
        // `VARARG`/`get_varargs` surface them. We build the frame and run `process`
        // directly rather than going through `execute`, which re-seats the stack at
        // the base and hardcodes call_arity = 0 (dropping the args).
        let n = res.len();
        self.stack_count = 0;
        self.ensure_stack();
        let mut ep = Ephemeral::new(mc);
        for param in res {
            self.push(param);
        }
        let frame_top = self.stack_count; // == n — the args are the vararg overflow below this
        self.push(Value::Function(obj)); // frame base / self slot
        self.body = obj;
        let closure = Gc::new(mc, Closure::new(obj, vec![]));
        let mut frame = CallFrame::new(closure, 0, n.min(u8::MAX as usize) as u8, 0);
        frame.base = frame_top;
        let out = self.process(&mut ep, vec![frame]);
        self.finish_run(mc, Finish::Call, out)
        // Ok(ExVal::Nil)

        // if !params.is_empty() {
        //     let mut bucket = vec![];
        //     let mut ep = Ephemeral::new(mc, self.stack.as_mut_ptr());
        //     for ev in params.into_iter() {
        //         match ev.into_value(self, mc) {
        //             Ok(v) => bucket.push(v),
        //             Err(e) => {
        //                 return Err(vec![ErrorTuple {
        //                     code: e,
        //                     location: (0, 0),
        //                 }])
        //             }
        //         }
        //     }
        //     self.stack_count += bucket.len();
        //     match self.external_functions.get(u) {
        //         Some(f) => {
        //             for param in bucket {
        //                 VM::push_raw(&mut ep, param);
        //             }
        //
        //             self.run(mc, *f)
        //         }
        //         None => Err(vec![ErrorTuple {
        //             code: SiltError::Unknown,
        //             location: (0, 0),
        //         }]),
        //     }
        // } else {
        //     match self.external_functions.get(u) {
        //         Some(f) => self.run(mc, *f),
        //         None => Err(vec![ErrorTuple {
        //             code: SiltError::Unknown,
        //             location: (0, 0),
        //         }]),
        //     }
        // }
    }

    pub(crate) fn capture_upvalue(
        &mut self,
        ep: &mut Ephemeral<'_, 'gc>,
        index: u8,
        frame: &CallFrame<'gc>,
    ) -> Gc<'gc, RefLock<UpValue<'gc>>> {
        #[cfg(feature = "dev-out")]
        frame.print_local_stack(&self.stack);
        let slot = frame.slot(index);
        devout!("2capture_upvalue at index {} : {}", index, self.stack[slot]);
        // `open_upvalues` is kept sorted ASCENDING by stack slot (lowest first).
        // That ordering is load-bearing: `close_n_upvalues` drains the tail (the
        // most-recently-declared locals, which sit at the highest slots). So to
        // find or insert we scan upward and stop at the first entry whose slot
        // is >= ours: equal means an upvalue already exists for this slot and
        // MUST be shared (so two closures over the same local see each other's
        // writes); greater is the insertion point. Every entry here is open, so
        // `slot()` is always `Some`.
        let mut insert_at = self.open_upvalues.len();
        for (i, up) in self.open_upvalues.iter().enumerate() {
            let loc = up.borrow().slot().unwrap_or(usize::MAX);
            if loc == slot {
                return *up;
            }
            if loc > slot {
                insert_at = i;
                break;
            }
        }

        let u = Gc::new(ep.mc, RefLock::new(UpValue::new(index, slot)));
        self.open_upvalues.insert(insert_at, u);

        #[cfg(feature = "dev-out")]
        self.print_upvalues();
        u

        //   self
        //     .open_upvalues
        //     .iter()
        //     // DEV originally we loop through until the pointer is not greater then the stack pointer
        //     .find(|upvalue| upvalue.index == index)
        // {
        //     Some(u) => u.clone(),
        //     None => {
        //         // let v = unsafe { stack.sub(index as usize) };
        //         let u = Rc::new(UpValue::new(index));
        //         self.open_upvalues.push(u.clone());
        //         u
        //     }
        // }

        // let mut prev = stack;
        // for _ in 0..index {
        //     prev = unsafe { prev.sub(1) };
        // }
        // unsafe { prev.read() }
    }

    #[allow(dead_code)]
    fn close_upvalue(&mut self, _value: Value) {
        devout!("close_upvalue: {}", _value);
        todo!()

        // for up in
        // self.open_upvalues
        //     .iter()
        //     .find(|up| {
        //         let mut upvalue = up.borrow_mut();
        //         if upvalue.index >= self.stack_count as u8 {
        //             false
        //         } else {
        //             true
        //         }
        //     })
        //     .unwrap()
        //     .borrow_mut()
        //     .close(value);
        // TODO
        // self.open_upvalues.retain(|up| {
        //     let mut upvalue = up.borrow_mut();
        //     if upvalue.index >= self.stack_count as u8 {
        //         upvalue.close(value);
        //         false
        //     } else {
        //         true
        //     }
        // });
    }

    /// Where the running native was called from in script: the chunk, the function and
    /// the source span of the call expression. `None` when no native is running, or
    /// when the host called it directly rather than a script.
    pub fn call_site(&self) -> Option<CallSite> {
        let (proto, ip) = self.native_caller?;
        let ((line, column), (end_line, end_column)) = proto.chunk.get_span(ip);
        Some(CallSite {
            chunk: proto.chunk_name.clone(),
            function: if proto.is_script { None } else { proto.name.clone() },
            line,
            column,
            end_line,
            end_column,
        })
    }

    /// create a new String Value; like tables, strings are collected, so they need `mc`
    pub fn new_string(&self, mc: &Mutation<'gc>, s: impl Into<Box<str>>) -> Value<'gc> {
        Value::String(LuaStr::gc(mc, s))
    }

    /// create a new Table Value, iterating our primative table id counter
    pub fn new_table(&self, mc: &Mutation<'gc>) -> Value<'gc> {
        let t = Table::new(&self.metrics, *self.table_counter.borrow());
        *self.table_counter.borrow_mut() += 1;
        Value::Table(Gc::new(mc, RefLock::new(t)))
    }

    /// create a new Table Value from an existing hashmap, iterates our primative table id counter
    pub fn convert_table(&mut self, mc: &Mutation<'gc>, data: &ExTable) -> InnerResult<'gc> {
        let id = *self.table_counter.borrow();
        let t = Table::wrap_map(self, mc, id, data)?;
        *self.table_counter.borrow_mut() += 1;
        Ok(Value::Table(Gc::new(mc, RefLock::new(t))))
    }

    pub fn table_from_array<A, I>(&self, mc: &Mutation<'gc>, array: I) -> Value<'gc>
    where
        I: IntoIterator<Item = A>,
        A: Into<Value<'gc>>,
    {
        let mut t = Table::new(&self.metrics, *self.table_counter.borrow());
        *self.table_counter.borrow_mut() += 1;
        t.concat_array(array);

        Value::Table(Gc::new(mc, RefLock::new(t)))
    }

    pub fn raw_table(&self) -> Table<'gc> {
        let t = Table::new(&self.metrics, *self.table_counter.borrow());
        *self.table_counter.borrow_mut() += 1;
        t
    }

    pub fn wrap_table(&self, mc: &Mutation<'gc>, t: Table<'gc>) -> Value<'gc> {
        Value::Table(Gc::new(mc, RefLock::new(t)))
    }

    // pub fn wrap_table(&self, t: Table) -> InnerResult<'gc> {
    //     if let Some(mc) = self.mutator_ref {
    //         return Ok(Value::Table(Gc::new(mc, RefLock::new(t))));
    //     }
    //     Err(SiltError::Unknown)
    // }

    fn build_table(&mut self, ep: &mut Ephemeral<'_, 'gc>, n: usize) -> Result<(), SiltError> {
        let offset = n + 1;
        let table_point = self.stack_count - offset;
        if let Value::Table(t) = &self.stack[table_point] {
            let t = *t;
            let mut b = t.borrow_mut(ep.mc);
            // the n values above the table, in source order
            for value in self.stack[table_point + 1..self.stack_count].iter_mut() {
                b.raw_push(take(value));
            }
            self.stack_count = table_point + 1;
            Ok(())
        } else {
            Err(SiltError::ChunkCorrupt) // shouldn't happen unless our compiler really screwed up
        }
    }

    /** Used at table creation to simplify direct index insertion */
    fn insert_immediate_table(
        &mut self,
        ep: &mut Ephemeral<'_, 'gc>,
        offset: u8,
    ) -> Result<(), SiltError> {
        // -3 because -1 for top of stack, -1 for key, -1 for value, and then offset from there
        let table_point = self.stack_count - offset as usize - 3;
        if let Value::Table(t) = &self.stack[table_point] {
            let t = *t;
            let value = self.pop();
            let key = self.pop();
            t.borrow_mut(ep.mc).set(key, value);
            Ok(())
        } else {
            Err(SiltError::ChunkCorrupt) // shouldn't happen unless our compiler really screwed up
        }
    }

    /**
     * Compares indexes on stack by depth amount, if set value not passed we act as a getter and push value at index on to stack
     * Unintentional pun
     */
    /// Resolve `table[key]` with Lua `__index` semantics: return the raw value if the
    /// key is present, otherwise follow a table-valued `__index` metafield (chaining
    /// through nested metatables, the basis of class inheritance). A function-valued
    /// `__index` would require invoking a closure mid-lookup and is not yet handled
    /// here — such a key resolves to `Nil` for now.
    #[inline(always)]
    fn meta_index_get(
        &mut self,
        mc: &Mutation<'gc>,
        current: Gc<'gc, RefLock<Table<'gc>>>,
        key: &Value<'gc>,
    ) -> Result<Value<'gc>, SiltError> {
        // The key is present, or there is no metatable to ask: the common case
        // stays inline in the dispatch loop.
        {
            let t = current.borrow();
            let raw = t.get_value(key);
            if !matches!(raw, Value::Nil) || !t.has_metatable() {
                return Ok(raw);
            }
        }
        self.meta_index_chain(mc, current, key)
    }

    #[inline(never)]
    fn meta_index_chain(
        &mut self,
        mc: &Mutation<'gc>,
        mut current: Gc<'gc, RefLock<Table<'gc>>>,
        key: &Value<'gc>,
    ) -> Result<Value<'gc>, SiltError> {
        // Bound the metatable chain to avoid spinning on a cyclic `__index`.
        for _ in 0..100 {
            let raw = current.borrow().get_value(key);
            if !matches!(raw, Value::Nil) {
                return Ok(raw);
            }
            // Bind before matching so the table borrow releases before we reassign.
            let next = current.borrow().meta_index();
            match next {
                Some(Value::Table(idx)) => current = idx,
                // `__index = function(t, k) … end`: called with the table whose lookup
                // missed and the key; its first result is the value.
                Some(f @ (Value::Closure(_) | Value::NativeFunction(_))) => {
                    return self.call_protected(mc, f, &[Value::Table(current), *key]);
                }
                _ => return Ok(Value::Nil),
            }
        }
        Ok(Value::Nil)
    }

    /// `t[key] = value` honouring `__newindex`: when `key` is absent from `t` and its
    /// metatable has a `__newindex`, a function is called as `f(t, key, value)` and a
    /// table receives the assignment instead (itself subject to its own `__newindex`).
    #[inline(never)]
    fn meta_newindex_set(
        &mut self,
        mc: &Mutation<'gc>,
        mut current: Gc<'gc, RefLock<Table<'gc>>>,
        key: Value<'gc>,
        value: Value<'gc>,
    ) -> Result<(), SiltError> {
        for _ in 0..100 {
            let handler = {
                let t = current.borrow();
                match t.meta_newindex() {
                    Some(h) if matches!(t.get_value(&key), Value::Nil) => Some(h),
                    _ => None,
                }
            };
            match handler {
                Some(Value::Table(next)) => current = next,
                Some(f @ (Value::Closure(_) | Value::NativeFunction(_))) => {
                    self.call_protected(mc, f, &[Value::Table(current), key, value])?;
                    return Ok(());
                }
                _ => break,
            }
        }
        current.borrow_mut(mc).set(key, value);
        Ok(())
    }

    fn operate_table(
        &mut self,
        ep: &mut Ephemeral<'_, 'gc>,
        depth: u8,
        set: Option<Value<'gc>>,
    ) -> Result<(), SiltError> {
        // let value = unsafe { ep.ip.read() };
        // let value = unsafe { ep.ip.replace(Value::Nil) };

        let u = depth as usize + 1;
        let decrease = match set {
            Some(_) => u,
            None => u - 1,
        };
        let table_point = self.stack_count - u;
        let table = &self.stack[table_point];
        if matches!(table, Value::Table(_) | Value::UserData(_)) || is_vector(table) {
            // Each link may be a table or a userdata: `b.ent.x = v` walks the
            // table `b` to the userdata `b.ent`, then sets its field.
            let mut current = table.clone();
            let top = self.stack_count;
            for i in 1..=depth {
                // Keys sit on the stack in source order above the table:
                // [table, key1, key2, ... keyN] with keyN on top (top - 1).
                // Navigation must consume them left-to-right, so step i reads
                // key i at top - (depth - i + 1) — NOT top - i, which would
                // walk the chain backwards (t[keyN] first → nil for depth >= 2).
                let key = take(&mut self.stack[top - (depth - i + 1) as usize]);
                devout!("get from table with key: {}", key);
                if i == depth {
                    self.stack_count -= decrease;
                    match set {
                        Some(value) => {
                            match &current {
                                Value::Table(t) => {
                                    if t.borrow().has_metatable() {
                                        self.meta_newindex_set(ep.mc, *t, key, value)?;
                                    } else {
                                        (*t).borrow_mut(ep.mc).set(key, value);
                                    }
                                }
                                // The wrapper holds no `Gc`, and the payload sits behind
                                // its own lock, so a shared borrow (no write barrier)
                                // is enough even to set.
                                Value::UserData(ud) => {
                                    crate::userdata::vm_integration::set_field_key(
                                        self,
                                        &self.userdata_registry,
                                        ep.mc,
                                        &ud.borrow(),
                                        &key,
                                        value,
                                    )?;
                                }
                                v => return Err(vector_read_only(v, &key)),
                            }
                            self.stack[table_point] = Value::Nil;
                        }
                        None => {
                            let out = match &current {
                                Value::Table(t) => self.meta_index_get(ep.mc, *t, &key)?,
                                Value::UserData(ud) => {
                                    crate::userdata::vm_integration::get_field_key(
                                        self,
                                        &self.userdata_registry,
                                        ep.mc,
                                        &ud.borrow(),
                                        &key,
                                    )?
                                }
                                v => vector_field(v, &key)?,
                            };
                            self.stack[table_point] = out;
                        }
                    }
                    return Ok(());
                } else {
                    let check = match &current {
                        // through `__index`, like the final link: `obj.inherited.x`
                        Value::Table(t) => Some(self.meta_index_get(ep.mc, *t, &key)?),
                        Value::UserData(ud) => {
                            Some(crate::userdata::vm_integration::get_field_key(
                                self,
                                &self.userdata_registry,
                                ep.mc,
                                &ud.borrow(),
                                &key,
                            )?)
                        }
                        // a component is a number, so nothing past it can be indexed
                        v => {
                            let c = vector_field(v, &key)?;
                            return Err(SiltError::Custom(format!(
                                "cannot index '{}' of {}: it is a {}",
                                field_key(&key),
                                v.type_name(),
                                c.type_name()
                            )));
                        }
                    };
                    match check {
                        Some(v @ (Value::Table(_) | Value::UserData(_))) => {
                            current = v;
                        }
                        Some(v) if is_vector(&v) => {
                            current = v;
                        }
                        Some(Value::Nil) | None => {
                            return Err(SiltError::VmNonTableOperations(ValueTypes::Nil));
                        }
                        Some(v) => {
                            return Err(SiltError::VmNonTableOperations(v.to_error()));
                        }
                    }
                }
            }
            Err(SiltError::VmRuntimeError)
        } else {
            Err(SiltError::VmNonTableOperations(table.to_error()))
        }

        // self.stack_count -= 1;
        // unsafe { ep.ip = ep.ip.sub(1) };
        // let v = unsafe { ep.ip.replace(Value::Nil) };
        // // TODO is there a way to read without segfaulting?
        // // We'd have to list the value to be forggoten, but is this even faster?
        // // let v = unsafe { ep.ip.read() };
        // devout!("pop: {}", v);
        // v

        // // let value = self.stack[self.stack_count - (index as usize) - 1].clone();
        // if let Value::Table(t) = value {
        //     t
        // } else {
        //     unreachable!("Only tables can be indexed")
        // }
    }

    /// Handle binary operations with UserData
    /// Dispatch a comparison metamethod (`__eq`/`__lt`/`__le`) on a userdata, returning
    /// `Some(bool)` (its result coerced to truthiness) if the metamethod exists, or
    /// `None` if absent so the caller can fall back to raw/identity semantics.
    pub(crate) fn ud_meta_bool(
        &mut self,
        mc: &Mutation<'gc>,
        userdata: InnerUserData<'gc>,
        op: MetaMethod,
        args: &[Value<'gc>],
    ) -> Result<Option<bool>, SiltError> {
        match crate::userdata::vm_integration::call_meta_method(self, mc, userdata, op, args) {
            Ok(v) => Ok(Some(Self::is_truthy(&v))),
            Err(SiltError::MetaMethodMissing(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub(crate) fn handle_userdata_binary_op(
        &mut self,
        ep: &mut Ephemeral<'_, 'gc>,
        userdata: InnerUserData<'gc>,
        op: MetaMethod,
        right: Value<'gc>,
    ) -> Result<Value<'gc>, SiltError> {
        // `userdata` is a `Copy` Gc, so it can be both the receiver arg (args[0], which
        // the closure re-borrows internally) and the lookup handle. Do NOT pre-borrow it.
        let ud_val = Value::UserData(userdata);
        crate::userdata::vm_integration::call_meta_method(
            self,
            ep.mc,
            userdata,
            op,
            &[ud_val, right],
        )
    }

    pub fn testy<'a>(&mut self, _mc: &'a Mutation<'gc>, _name: &str) {}

    /** Register a native function on the global table  */
    // pub fn register_native_function<T, F, R>(&self, mc: &Mutation<'gc>, name: &str, function: F)
    // where
    //     R: ToLua<'gc>,
    //     F: Fn(&mut VM<'gc>, &Mutation<'gc>, T) -> ToInnerResult<'gc, R> + 'gc,
    //     T: for<'f> FromLuaMulti<'f, 'gc>,
    // {
    //     let raw = NativeFunctionRaw::new(function);
    //
    //     let f = WrappedFn { f: Rc::new(raw) };
    //
    //     self.globals
    //         .borrow_mut(mc)
    //         .insert(name.into(), Value::NativeFunction(Gc::new(mc, f)));
    // }

    // /// Register a UserData type with the VM
    // pub fn register_userdata_type<T: UserData>(&mut self) {
    //     self.userdata_registry.register::<T>();
    // }

    /// Create a UserData value
    pub fn create_userdata<T: UserData>(&mut self, mc: &Mutation<'gc>, data: T) -> Value<'gc> {
        crate::userdata::vm_integration::create_userdata(
            &mut self.userdata_registry,
            mc,
            data,
            &mut self.userdata_stack,
        )
    }

    /// Create a UserData wrapper without creating a value object
    pub fn create_userdata_raw<T: UserData>(
        &mut self,
        mc: &Mutation<'gc>,
        data: T,
    ) -> UserDataWrapper {
        crate::userdata::vm_integration::create_userdata_raw(
            &mut self.userdata_registry,
            mc,
            data,
            &mut self.userdata_stack,
        )
    }

    /// Create a UserData wrapper without creating a value object
    pub fn create_userdata_tuple<T: UserData>(
        &mut self,
        mc: &Mutation<'gc>,
        data: T,
    ) -> (Value<'gc>, WeakWrapper) {
        let (ud, weak) = crate::userdata::vm_integration::create_userdata_tuple(
            &mut self.userdata_registry,
            mc,
            data,
        );

        let ud_gc = Gc::new(mc, RefLock::new(ud));
        (Value::UserData(ud_gc), weak)
    }

    /** Load standard library functions */
    pub fn load_standard_library<'a>(&'a mut self, mc: &Mutation<'gc>) {
        debug_assert!(
            STANDARD_GLOBALS.contains(&"print"),
            "keep STANDARD_GLOBALS in sync with the registrations below"
        );
        // macro_rules! register_native_fn {
        //     ($name:expr, $func:expr) => {
        //         self.register_native_function::<Vec<Value>, _, _>(mc, $name, $func)
        //     };
        //
        //     ($name:expr, $func:expr, $input_type:ty) => {
        //         self.register_native_function::<$input_type, _, _>(mc, $name, $func)
        //     };
        // }

        // let v=Self::register_native_function(mc,crate::standard::clock);
        self.register_native_function(mc, "clock", crate::standard::clock);
        // self.inser( mc, "clock", v);
        // register_native_fn!("clock", crate::standard::clock, ());
        self.register_native_function(mc, "print", crate::standard::print);
        self.register_native_function(mc, "setmetatable", crate::standard::setmetatable);
        self.register_native_function(mc, "getmetatable", crate::standard::getmetatable);
        self.register_native_function(mc, "test_ent", crate::standard::test_ent);

        // base functions
        self.register_native_function(mc, "type", crate::standard::lua_type);
        self.register_native_function(mc, "tostring", crate::standard::tostring);
        self.register_native_function(mc, "tonumber", crate::standard::tonumber);
        self.register_native_function(mc, "assert", crate::standard::assert);
        self.register_native_function(mc, "error", crate::standard::error);
        self.register_native_multi_function(mc, "pcall", crate::standard::lua_pcall);
        self.register_native_multi_function(mc, "select", crate::standard::lua_select);
        self.register_native_function(mc, "rawget", crate::standard::rawget);
        self.register_native_function(mc, "rawset", crate::standard::rawset);
        self.register_native_multi_function(mc, "next", crate::standard::lua_next);
        self.register_native_multi_function(mc, "pairs", crate::standard::lua_pairs);
        self.register_native_multi_function(mc, "ipairs", crate::standard::lua_ipairs);

        let mut table = self.raw_table();
        self.register_native_function_to(mc, &mut table, "insert", crate::standard::table_insert);
        self.register_native_function_to(mc, &mut table, "remove", crate::standard::table_remove);
        self.register_native_multi_function_to(mc, &mut table, "sort", crate::standard::table_sort);
        self.register_native_multi_function_to(mc, &mut table, "concat", crate::standard::table_concat);
        self.register_native_multi_function_to(mc, &mut table, "unpack", crate::standard::table_unpack);
        let t = self.wrap_table(mc, table);
        self.globals.borrow_mut(mc).set(Value::String(LuaStr::gc(mc, "table")), t);

        // os: just the clocks (no files, processes or environment)
        let mut os = self.raw_table();
        self.register_native_function_to(mc, &mut os, "clock", crate::standard::os_clock);
        self.register_native_function_to(mc, &mut os, "time", crate::standard::os_time);
        let os = self.wrap_table(mc, os);
        self.globals.borrow_mut(mc).set(Value::String(LuaStr::gc(mc, "os")), os);

        // math library
        let mut math = self.raw_table();
        self.register_native_function_to(mc, &mut math, "floor", crate::standard::math_floor);
        self.register_native_function_to(mc, &mut math, "modf", crate::standard::math_modf);
        self.register_native_function_to(mc, &mut math, "ceil", crate::standard::math_ceil);
        self.register_native_function_to(mc, &mut math, "abs", crate::standard::math_abs);
        self.register_native_function_to(mc, &mut math, "sqrt", crate::standard::math_sqrt);
        self.register_native_function_to(mc, &mut math, "sin", crate::standard::math_sin);
        self.register_native_function_to(mc, &mut math, "cos", crate::standard::math_cos);
        self.register_native_function_to(mc, &mut math, "tan", crate::standard::math_tan);
        self.register_native_function_to(mc, &mut math, "asin", crate::standard::math_asin);
        self.register_native_function_to(mc, &mut math, "acos", crate::standard::math_acos);
        self.register_native_function_to(mc, &mut math, "atan", crate::standard::math_atan);
        self.register_native_function_to(mc, &mut math, "exp", crate::standard::math_exp);
        self.register_native_function_to(mc, &mut math, "log", crate::standard::math_log);
        self.register_native_function_to(mc, &mut math, "fmod", crate::standard::math_fmod);
        self.register_native_function_to(mc, &mut math, "min", crate::standard::math_min);
        self.register_native_function_to(mc, &mut math, "max", crate::standard::math_max);
        self.register_native_function_to(mc, &mut math, "random", crate::standard::math_random);
        self.register_native_function_to(
            mc,
            &mut math,
            "randomseed",
            crate::standard::math_randomseed,
        );
        math.set(Value::String(LuaStr::gc(mc, "pi")), Value::Number(std::f64::consts::PI));
        math.set(Value::String(LuaStr::gc(mc, "huge")), Value::Number(f64::INFINITY));
        math.set(Value::String(LuaStr::gc(mc, "maxinteger")), Value::Integer(i64::MAX));
        math.set(Value::String(LuaStr::gc(mc, "mininteger")), Value::Integer(i64::MIN));
        let math_t = self.wrap_table(mc, math);
        self.globals.borrow_mut(mc).set(Value::String(LuaStr::gc(mc, "math")), math_t);

        // string library
        let mut string = self.raw_table();
        self.register_native_function_to(mc, &mut string, "len", crate::standard::string_len);
        self.register_native_function_to(mc, &mut string, "sub", crate::standard::string_sub);
        self.register_native_function_to(mc, &mut string, "upper", crate::standard::string_upper);
        self.register_native_function_to(mc, &mut string, "lower", crate::standard::string_lower);
        self.register_native_function_to(mc, &mut string, "rep", crate::standard::string_rep);
        self.register_native_function_to(
            mc,
            &mut string,
            "reverse",
            crate::standard::string_reverse,
        );
        self.register_native_function_to(mc, &mut string, "byte", crate::standard::string_byte);
        self.register_native_function_to(mc, &mut string, "char", crate::standard::string_char);
        self.register_native_function_to(mc, &mut string, "format", crate::standard::string_format);
        // Pattern-matching functions return a variable number of values, so they use the
        // multi-return registration path.
        self.register_native_multi_function_to(mc, &mut string, "find", crate::standard::string_find);
        self.register_native_multi_function_to(
            mc,
            &mut string,
            "match",
            crate::standard::string_match,
        );
        self.register_native_multi_function_to(mc, &mut string, "gsub", crate::standard::string_gsub);
        self.register_native_multi_function_to(
            mc,
            &mut string,
            "gmatch",
            crate::standard::string_gmatch,
        );
        let string_t = self.wrap_table(mc, string);
        self.string_lib = string_t;
        self.globals.borrow_mut(mc).set(Value::String(LuaStr::gc(mc, "string")), string_t);

        // Vector library (feature `vector`): global `vec2`/`vec3`/`vec4` constructors,
        // the `quat` constructor table, and the `vec` method table shared by vectors and quats
        // (`v:length()` etc., dispatched like the string library).
        #[cfg(feature = "vector")]
        {
            self.register_native_function(mc, "vec2", crate::vector_lib::vec2);
            self.register_native_function(mc, "vec3", crate::vector_lib::vec3);
            self.register_native_function(mc, "vec4", crate::vector_lib::vec4);
            // `quat` is a table of constructors (`quat.axis`, ...) that can also be
            // called: `quat(x, y, z, w)` / `quat()` go through its `__call`.
            let mut quat = self.raw_table();
            self.register_native_function_to(mc, &mut quat, "axis", crate::vector_lib::quat_axis);
            self.register_native_function_to(mc, &mut quat, "euler", crate::vector_lib::quat_euler);
            self.register_native_function_to(mc, &mut quat, "between", crate::vector_lib::quat_between);
            self.register_native_function_to(mc, &mut quat, "look", crate::vector_lib::quat_look);
            let mut quat_meta = self.raw_table();
            self.register_native_function_to(mc, &mut quat_meta, "__call", crate::vector_lib::quat_call);
            quat.set_metatable(self.wrap_table(mc, quat_meta));
            let quat_t = self.wrap_table(mc, quat);
            self.globals.borrow_mut(mc).set(Value::String(LuaStr::gc(mc, "quat")), quat_t);
            let mut vec = self.raw_table();
            self.register_native_function_to(mc, &mut vec, "length", crate::vector_lib::length);
            self.register_native_function_to(
                mc,
                &mut vec,
                "length_squared",
                crate::vector_lib::length_squared,
            );
            self.register_native_function_to(mc, &mut vec, "normalize", crate::vector_lib::normalize);
            self.register_native_function_to(mc, &mut vec, "dot", crate::vector_lib::dot);
            self.register_native_function_to(mc, &mut vec, "distance", crate::vector_lib::distance);
            self.register_native_function_to(mc, &mut vec, "cross", crate::vector_lib::cross);
            self.register_native_function_to(mc, &mut vec, "reflect", crate::vector_lib::reflect);
            self.register_native_function_to(mc, &mut vec, "lerp", crate::vector_lib::lerp);
            self.register_native_function_to(mc, &mut vec, "unpack", crate::vector_lib::unpack);
            self.register_native_function_to(mc, &mut vec, "ray_plane", crate::vector_lib::ray_plane);
            self.register_native_function_to(mc, &mut vec, "ray_sphere", crate::vector_lib::ray_sphere);
            self.register_native_function_to(mc, &mut vec, "ray_box", crate::vector_lib::ray_box);
            self.register_native_function_to(
                mc,
                &mut vec,
                "ray_triangle",
                crate::vector_lib::ray_triangle,
            );
            self.register_native_function_to(mc, &mut vec, "min", crate::vector_lib::min);
            self.register_native_function_to(mc, &mut vec, "max", crate::vector_lib::max);
            self.register_native_function_to(mc, &mut vec, "abs", crate::vector_lib::abs);
            self.register_native_function_to(mc, &mut vec, "floor", crate::vector_lib::floor);
            self.register_native_function_to(mc, &mut vec, "clamp", crate::vector_lib::clamp);
            self.register_native_function_to(mc, &mut vec, "angle", crate::vector_lib::angle);
            self.register_native_function_to(mc, &mut vec, "project", crate::vector_lib::project);
            self.register_native_function_to(mc, &mut vec, "with_x", crate::vector_lib::with_x);
            self.register_native_function_to(mc, &mut vec, "with_y", crate::vector_lib::with_y);
            self.register_native_function_to(mc, &mut vec, "with_z", crate::vector_lib::with_z);
            self.register_native_function_to(mc, &mut vec, "with_w", crate::vector_lib::with_w);
            self.register_native_function_to(mc, &mut vec, "inverse", crate::vector_lib::inverse);
            self.register_native_function_to(mc, &mut vec, "slerp", crate::vector_lib::slerp);
            self.register_native_function_to(mc, &mut vec, "euler", crate::vector_lib::euler);
            self.register_native_function_to(mc, &mut vec, "axis", crate::vector_lib::axis);
            let vec_t = self.wrap_table(mc, vec);
            self.vec_lib = vec_t;
            self.globals.borrow_mut(mc).set(Value::String(LuaStr::gc(mc, "vec")), vec_t);
        }

        // Example of closure without turbofish
        // let test = Box::new(5);
        // register_fn!("test_closure", move |_, _, _: ()| {
        //     Ok((*test).into())
        // }, ());
    }

    // pub fn register_native_function3<T, F, R>(
    //     // vm: &VM<'gc>,
    //     _function: F,
    // ) where
    //     R: ToLua<'gc> + 'gc,
    //     T: for<'a> FromLuaMulti<'gc> + 'gc,
    //     F: Fn(&mut VM<'gc>, T) -> R,
    // {
    //     // Value::NativeFunction(Gc::new(mc, f))
    // }

    pub fn register_native_function<A, F, R>(
        &mut self,
        // vm: &VM<'gc>,
        mc: &Mutation<'gc>,
        name: &str,
        function: F,
    ) where
        A: FromLuaMulti<'gc>,
        // <T as FromLuaMulti<'gc>>::Output
        F: Fn(&mut VM<'gc>, &Mutation<'gc>, A) -> Result<R, SiltError> + 'gc,
        R: ToLuaMulti<'gc> + 'gc,
    {
        let raw = NativeFunctionRaw::new::<A, _, _>(function);

        let f = WrappedFn { f: Rc::new(raw) };
        // Value::NativeFunction(Gc::new(mc, f))
        let v = Value::NativeFunction(Gc::new(mc, f));
        // println!("add native {}, {}", name,v);
        self.globals.borrow_mut(mc).set(Value::String(LuaStr::gc(mc, name)), v);
    }

    /// Register a multi-return native function (raw arg slice in, `Vec<Value>` out).
    pub fn register_native_multi_function<F>(&mut self, mc: &Mutation<'gc>, name: &str, function: F)
    where
        F: Fn(&mut VM<'gc>, &Mutation<'gc>, &[Value<'gc>]) -> Result<Vec<Value<'gc>>, SiltError>
            + 'gc,
    {
        let raw = NativeFunctionRaw::new_multi(function);
        let f = WrappedFn { f: Rc::new(raw) };
        let v = Value::NativeFunction(Gc::new(mc, f));
        self.globals.borrow_mut(mc).set(Value::String(LuaStr::gc(mc, name)), v);
    }

    /// Like [`register_native_multi_function`] but binds the multi-return native into
    /// the given table (e.g. `table.unpack`) rather than the global scope.
    pub fn register_native_multi_function_to<F>(
        &mut self,
        mc: &Mutation<'gc>,
        table: &mut Table<'gc>,
        name: &str,
        function: F,
    ) where
        F: Fn(&mut VM<'gc>, &Mutation<'gc>, &[Value<'gc>]) -> Result<Vec<Value<'gc>>, SiltError>
            + 'gc,
    {
        let raw = NativeFunctionRaw::new_multi(function);
        let f = WrappedFn { f: Rc::new(raw) };
        table.set(Value::String(LuaStr::gc(mc, name)), Value::NativeFunction(Gc::new(mc, f)));
    }
    //
    pub fn register_native_function_to<A, F, R>(
        &mut self,
        // vm: &VM<'gc>,
        mc: &Mutation<'gc>,
        table: &mut Table<'gc>,
        name: &str,
        function: F,
    ) where
        A: FromLuaMulti<'gc>,
        // <T as FromLuaMulti<'gc>>::Output
        F: Fn(&mut VM<'gc>, &Mutation<'gc>, A) -> Result<R, SiltError> + 'gc,
        R: ToLuaMulti<'gc> + 'gc,
    {
        let raw = NativeFunctionRaw::new::<A, _, _>(function);

        let f = WrappedFn { f: Rc::new(raw) };
        // Value::NativeFunction(Gc::new(mc, f))
        let v = Value::NativeFunction(Gc::new(mc, f));
        table.set(Value::String(LuaStr::gc(mc, name)), v);
    }
    // pub fn register_native_function<T, R>(
    //     &mut self,
    //     mc: &Mutation<'gc>,
    //     name: &str,
    //     function:  fn(&mut VM<'gc>, &Mutation<'gc>, T) -> R,
    // )
    // where
    //     R: ToLua<'gc> + 'gc,
    //     T: for<'f> FromLuaMulti<'f, 'gc> + 'gc,
    // {
    //     let raw = NativeFunctionRaw::new(function);
    //
    //     let f = WrappedFn { f: Rc::new(raw) };
    //     let v=Value::NativeFunction(Gc::new(mc, f));
    //     self.globals.borrow_mut(mc).insert(name.into(), v);
    // }

    /// Clean up dropped UserData references from the userdata_stack
    // pub fn cleanup_userdata(&self) {
    //     let mut stack = self.userdata_stack.unwrap();
    //     for i in 0..stack.0.len() {
    //         if let Some(weak_wrapper) = &stack.0[i] {
    //             // Check if the UserData is still referenced in the VM
    //             if weak_wrapper.is_dropped() {
    //                 // If the original UserDataWrapper has been dropped, set to None in the stack
    //                 stack.0[i] = None;
    //             }
    //         }
    //     }
    // }

    /// Get a UserData from the userdata_stack by index
    // pub fn get_userdata_by_index(&self, index: usize) -> Option<UserDataWrapper> {
    //     let stack = self.userdata_stack.unwrap();
    //     if index < stack.0.len() {
    //         if let Some(weak_wrapper) = &stack.0[index] {
    //             return weak_wrapper.upgrade();
    //         }
    //     }
    //     None
    // }
    //
    //
    #[allow(dead_code)]
    fn print_raw_stack(&self) {
        println!("=== Stack ({}) ===", self.stack_count);
        // 0 to stack_top
        print!("[");
        for i in self.stack.iter() {
            print!("{} ", i);
        }
        print!("]");
        println!("---");
    }

    pub fn print_stack(&self) {
        println!("=== Stack ({}) ===", self.stack_count);
        print!("░");
        let mut c = 0;
        for i in self.stack.iter() {
            c += 1;
            if c > self.stack_count {
                break;
            }
            let s = format!("{:?}", i);
            if s == "nil" {
                print!("_");
            } else {
                print!("▒ {} ", i);
            }
        }
        println!("▒░");
        // println!("---");
    }
}

pub(crate) fn to_op_string(name: Option<&str>) -> Option<String> {
    name.map(|o| o.to_string())
}
