use std::{
    hash::{Hash, Hasher},
    marker::PhantomData,
    ops::Deref,
    rc::Rc,
};

use gc_arena::{lock::RefLock, Collect, Gc, Mutation};

#[cfg(feature = "vector")]
use crate::vec::{Quat, Vec2, Vec3, Vec4};
use crate::{
    error::{SiltError, ValueTypes},
    function::{Closure, FunctionObject, WrappedFn},
    lua::VM,
    prelude::UserData,
    lstr::{GcStr, LuaStr, StrKey},
    table::Table,
    userdata::{MetaMethod, UserDataWrapper},
};

/**
 * Increment self by value and operand type, if increment op fails then use fallback, for instance += would fallback to +
 * The fallback is used in scenarios where trying to adjust self would change the type, such as an integer to float
 */
macro_rules! binary_self_op {
    ($l:ident, $op:tt, $fallback:tt, $r:ident, $opp:tt) => {
        {
            match(&mut *$l, $r){
                (Value::Number(left), Value::Number(right))  => *left $op right,
                (Value::Integer(left), Value::Integer(right)) =>*left $op right,
                (Value::Number(left), Value::Integer(right)) => *left $op (*right as f64),
                // (Value::Integer(left), Value::Number(right)) => Some(Value::Number((*left as f64) $fallback right)),
                (Value::Integer(left), Value::Number(right)) =>  *$l= Value::Number((*left as f64) $fallback right),

                #[cfg(feature = "vector")]
                (Value::Vec2(left), Value::Vec2(right)) => *$l = Value::Vec2(*left $fallback *right),
                #[cfg(feature = "vector")]
                (Value::Vec3(left), Value::Vec3(right)) => *$l = Value::Vec3(*left $fallback *right),
                #[cfg(feature = "vector")]
                (Value::Vec4(left), Value::Vec4(right)) => *$l = Value::Vec4(*left $fallback *right),

                // TODO
                (ll,rr) => return Err(SiltError::ExpOpValueWithValue(ll.to_error(), MetaMethod::$opp, rr.to_error()))
            }
            Ok(())
        }
    };
}

// trait Testo {
//     fn yes(&self);
// }

/** Lua value enum representing different data types within a VM */
#[derive(Collect, Default, Clone, Copy)]
#[collect(no_drop)]
#[repr(u8)]
pub enum Value<'gc> {
    #[default]
    Nil,
    Integer(i64),
    Number(f64),
    Bool(bool),
    /** true for negative */
    Infinity(bool),
    // Bool(bool),
    // TODO in most cases strings are just copied around on the heap, this is expensive but saves us from using GC here
    // TODO 2 consider other encoding options for efficiency. Is having a seperate ASCII string type beneficial to only english speakers? how would other speaking languages handle ascii strings without needed glyphs?
    String(GcStr<'gc>),
    // List(Vec<Value>),
    // Map(HashMap<String, Value>),
    Table(Gc<'gc, RefLock<Table<'gc>>>),
    // Array // TODO lua 5 has an actual array type chosen contextually, how much faster can we make a table by using it?
    // Boxed()
    Function(Gc<'gc, FunctionObject<'gc>>), // closure: Environment,
    Closure(Gc<'gc, Closure<'gc>>),
    // Func(fn(Vec<Value>) -> Value)
    // NativeFunction(Gc<'gc, WrappedFn<'gc>>),
    NativeFunction(Gc<'gc, WrappedFn<'gc>>),
    UserData(Gc<'gc, RefLock<UserDataWrapper>>),
    #[cfg(feature = "vector")]
    Vec2(Vec2),
    #[cfg(feature = "vector")]
    Vec3(Vec3),
    #[cfg(feature = "vector")]
    Vec4(Vec4),
    #[cfg(feature = "vector")]
    Quat(Quat),
}

#[derive(Debug, Clone)]
pub enum ExVal {
    Nil,
    Integer(i64),
    Number(f64),
    Bool(bool),
    Infinity(bool),
    String(String),
    Table(crate::table::ExTable),
    Meta(String),
    UserData(String),
    #[cfg(feature = "vector")]
    Vec2(Vec2),
    #[cfg(feature = "vector")]
    Vec3(Vec3),
    #[cfg(feature = "vector")]
    Vec4(Vec4),
    #[cfg(feature = "vector")]
    Quat(Quat),
}

/// A float as Lua 5.4 writes it (`%.14g`, then `.0` if that reads as an
/// integer): `2.0`, `0.1`, `1e+21`, `-0.0`, `inf`, `nan`.
pub fn fmt_float(n: f64) -> String {
    if n.is_nan() {
        return if n.is_sign_negative() { "-nan" } else { "nan" }.into();
    }
    if n.is_infinite() {
        return if n < 0.0 { "-inf" } else { "inf" }.into();
    }
    let mut out = if n == 0.0 {
        if n.is_sign_negative() { "-0".to_string() } else { "0".to_string() }
    } else {
        // %.14g: 14 significant digits, scientific when the exponent is < -4 or >= 14
        let sci = format!("{:.13e}", n);
        let (mantissa, exp) = sci.split_once('e').unwrap();
        let exp: i32 = exp.parse().unwrap();
        let trim = |s: &str| -> String {
            if s.contains('.') {
                s.trim_end_matches('0').trim_end_matches('.').to_string()
            } else {
                s.to_string()
            }
        };
        if exp < -4 || exp >= 14 {
            format!("{}e{}{:02}", trim(mantissa), if exp < 0 { '-' } else { '+' }, exp.abs())
        } else {
            trim(&format!("{:.*}", (13 - exp) as usize, n))
        }
    };
    if out.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
        out.push_str(".0");
    }
    out
}

impl ExVal {
    pub fn into_value<'g>(
        &self,
        vm: &mut VM<'g>,
        mc: &Mutation<'g>,
    ) -> Result<Value<'g>, SiltError> {
        Ok(match self {
            ExVal::Nil => Value::Nil,
            ExVal::Bool(b) => Value::Bool(*b),
            ExVal::Number(n) => Value::Number(*n),
            ExVal::String(s) => Value::String(LuaStr::gc(mc, s.as_str())),
            ExVal::Table(t) => vm.convert_table(mc, t)?,
            ExVal::Integer(i) => Value::Integer(*i),
            ExVal::Infinity(b) => Value::Infinity(*b),
            ExVal::UserData(_) => return Err(SiltError::VmValBadConvert(ValueTypes::UserData)),
            ExVal::Meta(_) => return Err(SiltError::VmValBadConvert(ValueTypes::Function)),
            #[cfg(feature = "vector")]
            ExVal::Vec2(v) => Value::Vec2(*v),
            #[cfg(feature = "vector")]
            ExVal::Vec3(v) => Value::Vec3(*v),
            #[cfg(feature = "vector")]
            ExVal::Vec4(v) => Value::Vec4(*v),
            #[cfg(feature = "vector")]
            ExVal::Quat(v) => Value::Quat(*v),
        })
    }
    pub fn coerce_string(&self) -> String {
        match self {
            ExVal::String(s) => s.to_string(),
            ExVal::Integer(i) => i.to_string(),
            ExVal::Number(n) => fmt_float(*n),
            ExVal::Meta(m) => m.to_string(),
            ExVal::UserData(u) => u.to_string(),
            ExVal::Infinity(b) => format!("{}inf", if *b { "" } else { "-" }),
            ExVal::Bool(b) => b.to_string(),
            ExVal::Nil => "nil".to_string(),
            ExVal::Table(_) => "table".to_string(),
            #[cfg(feature = "vector")]
            ExVal::Vec2(v) => v.to_string(),
            #[cfg(feature = "vector")]
            ExVal::Vec3(v) => v.to_string(),
            #[cfg(feature = "vector")]
            ExVal::Vec4(v) => v.to_string(),
            #[cfg(feature = "vector")]
            ExVal::Quat(v) => v.to_string(),
        }
    }
}

pub enum MultiVal<'a, 'b> {
    Vecced(&'a [Value<'b>]),
    Single(&'a Value<'b>),
}

impl<'a, 'b> Into<&'a Value<'b>> for MultiVal<'a, 'b> {
    fn into(self) -> &'a Value<'b> {
        match self {
            MultiVal::Vecced(a) => {
                if !a.is_empty() {
                    &a[0]
                } else {
                    &Value::Nil
                }
            }
            MultiVal::Single(v) => v,
        }
    }
}

impl Eq for ExVal {}
impl PartialEq for ExVal {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (ExVal::Integer(i), ExVal::Integer(j)) => i == j,
            (ExVal::Number(i), ExVal::Number(j)) => i == j,
            (ExVal::Bool(i), ExVal::Bool(j)) => i == j,
            (ExVal::Nil, ExVal::Nil) => true,
            (ExVal::String(i), ExVal::String(j)) => i == j,
            (ExVal::Infinity(i), ExVal::Infinity(j)) => i == j,
            (ExVal::Table(i), ExVal::Table(j)) => i == j,
            _ => false,
        }
    }
}

impl From<Value<'_>> for ExVal {
    fn from(value: Value<'_>) -> Self {
        match value {
            Value::Nil => ExVal::Nil,
            Value::Integer(i) => ExVal::Integer(i),
            Value::Number(n) => ExVal::Number(n),
            Value::Bool(b) => ExVal::Bool(b),
            Value::Infinity(b) => ExVal::Infinity(b),
            Value::String(s) => ExVal::String(s.to_string()),
            Value::Table(t) => ExVal::Table(t.borrow().to_exval()),
            Value::Function(f) => ExVal::Meta(format!("{}", f)),
            Value::Closure(c) => ExVal::Meta(format!("=>({})", c.function)),
            Value::NativeFunction(_) => ExVal::Meta("native_function".to_string()),
            Value::UserData(u) => ExVal::UserData(format!("{} userdata", u.borrow().type_name())),
            #[cfg(feature = "vector")]
            Value::Vec2(v) => ExVal::Vec2(v),
            #[cfg(feature = "vector")]
            Value::Vec3(v) => ExVal::Vec3(v),
            #[cfg(feature = "vector")]
            Value::Vec4(v) => ExVal::Vec4(v),
            #[cfg(feature = "vector")]
            Value::Quat(v) => ExVal::Quat(v),
        }
    }
}

impl From<()> for ExVal {
    fn from(_: ()) -> Self {
        ExVal::Nil
    }
}
impl From<i64> for ExVal {
    fn from(value: i64) -> Self {
        ExVal::Integer(value)
    }
}

impl Hash for ExVal {
    fn hash<H: Hasher>(&self, state: &mut H) {
        core::mem::discriminant(self).hash(state);
    }
}

impl std::fmt::Display for ExVal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExVal::Integer(i) => write!(f, "{}", i),
            ExVal::Number(n) => write!(f, "{}", fmt_float(*n)),
            ExVal::Bool(b) => write!(f, "{}", b),
            ExVal::Nil => write!(f, "nil"),
            ExVal::String(s) | ExVal::Meta(s) => write!(f, "\"{}\"", s),
            ExVal::Infinity(b) => write!(f, "{}inf", if *b { "-" } else { "" }),
            ExVal::Table(t) => write!(f, "{}", t.to_string()),
            ExVal::UserData(u) => write!(f, "{}", u.to_string()),
            #[cfg(feature = "vector")]
            ExVal::Vec2(v) => write!(f, "{}", v),
            #[cfg(feature = "vector")]
            ExVal::Vec3(v) => write!(f, "{}", v),
            #[cfg(feature = "vector")]
            ExVal::Vec4(v) => write!(f, "{}", v),
            #[cfg(feature = "vector")]
            ExVal::Quat(v) => write!(f, "{}", v),
        }
    }
}

// pub enum ReferneceStore {
//     Table(HashMap<Value, Value>),
// }
pub struct Reference<T> {
    pub value: Rc<T>,
    pub id: usize,
}

impl std::fmt::Display for Value<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Value::Integer(i) => write!(f, "{}", i),
            Value::Number(n) => write!(f, "{}", fmt_float(*n)),
            Value::Bool(b) => write!(f, "{}", b),
            Value::Nil => write!(f, "nil"),
            Value::String(s) => write!(f, "\"{}\"", s),
            Value::Infinity(b) => write!(f, "{}inf", if *b { "-" } else { "" }),
            Value::NativeFunction(_) => write!(f, "native_function"),
            Value::Closure(c) => write!(f, "=>({})", c.function),
            Value::Function(ff) => write!(f, "{}", ff),
            Value::Table(t) => write!(f, "table[;{}]", t.borrow().len()),
            Value::UserData(_) => write!(f, "userdata"), // TODO
            #[cfg(feature = "vector")]
            Value::Vec2(v) => write!(f, "{}", v),
            #[cfg(feature = "vector")]
            Value::Vec3(v) => write!(f, "{}", v),
            #[cfg(feature = "vector")]
            Value::Vec4(v) => write!(f, "{}", v),
            #[cfg(feature = "vector")]
            Value::Quat(v) => write!(f, "{}", v),
            // Value::UserData(u) => write!(f, "{}", v),
        }
    }
}


impl core::fmt::Debug for Value<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}", self)
    }
}

impl<'v> Value<'v> {
    /** Condense value into a tiny enum for passing to errors*/
    pub fn to_error(&self) -> ValueTypes {
        match self {
            Value::Integer(_) => ValueTypes::Integer,
            Value::Number(_) => ValueTypes::Number,
            Value::Bool(_) => ValueTypes::Bool,
            Value::Nil => ValueTypes::Nil,
            Value::String(_) => ValueTypes::String,
            Value::Infinity(_) => ValueTypes::Infinity,
            Value::NativeFunction(_) => ValueTypes::NativeFunction,
            Value::Function { .. } => ValueTypes::Function,
            Value::Closure(_) => ValueTypes::Closure,
            Value::Table(_) => ValueTypes::Table,
            Value::UserData(_) => ValueTypes::UserData,
            #[cfg(feature = "vector")]
            Value::Vec2(_) => ValueTypes::Vec2,
            #[cfg(feature = "vector")]
            Value::Vec3(_) => ValueTypes::Vec3,
            #[cfg(feature = "vector")]
            Value::Vec4(_) => ValueTypes::Vec4,
            #[cfg(feature = "vector")]
            Value::Quat(_) => ValueTypes::Quat,
        }
    }
    /// Lua `type()` name. Integers/floats/infinity are all "number"; any callable
    /// is "function".
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Nil => "nil",
            Value::Integer(_) | Value::Number(_) | Value::Infinity(_) => "number",
            Value::Bool(_) => "boolean",
            Value::String(_) => "string",
            Value::Table(_) => "table",
            Value::Function(_) | Value::Closure(_) | Value::NativeFunction(_) => "function",
            Value::UserData(_) => "userdata",
            #[cfg(feature = "vector")]
            Value::Vec2(_) => "vec2",
            #[cfg(feature = "vector")]
            Value::Vec3(_) => "vec3",
            #[cfg(feature = "vector")]
            Value::Vec4(_) => "vec4",
            #[cfg(feature = "vector")]
            Value::Quat(_) => "quat",
        }
    }

    /** normal to_string takes some liberties for convenient display purposes. This more raw
     * approach is used for UserData hashmap lookup*/
    pub fn pure_string(&self) -> String {
        match self {
            // Value::Bool(b) => write!(f, "{}", b),
            // Value::Nil => write!(f, "nil"),
            // Value::String(s) => write!(f, "\"{}\"", s),
            // Value::Infinity(b) => write!(f, "{}inf", if *b { "-" } else { "" }),
            // Value::NativeFunction(_) => write!(f, "native_function"),
            // Value::Closure(c) => write!(f, "=>({})", c.function),
            // Value::Function(ff) => write!(f, "{}", ff),
            // Value::Table(_t) => write!(f, "{}", 't'),
            // Value::UserData(u) => write!(f, "userdata")
            Value::String(s) => s.to_string(),
            _ => "NA".to_string(),
        }
    }
    pub fn coerce_string(&self) -> String {
        match self {
            Value::String(s) => s.to_string(),
            Value::Integer(i) => i.to_string(),
            Value::Number(n) => fmt_float(*n),
            Value::NativeFunction(_) => "native_function".to_string(),
            Value::Function(f) => match &f.name {
                Some(s) => s.to_owned(),
                None => "generic_function".to_string(),
            },
            Value::Closure(_) => "closure".to_string(),
            Value::UserData(_) => "userdata".to_string(),
            Value::Infinity(b) => format!("{}inf", if *b { "" } else { "-" }),
            Value::Bool(b) => b.to_string(),
            Value::Nil => "nil".to_string(),
            Value::Table(_) => "table".to_string(),
            #[cfg(feature = "vector")]
            Value::Vec2(v) => v.to_string(),
            #[cfg(feature = "vector")]
            Value::Vec3(v) => v.to_string(),
            #[cfg(feature = "vector")]
            Value::Vec4(v) => v.to_string(),
            #[cfg(feature = "vector")]
            Value::Quat(v) => v.to_string(),
        }
    }

    /// gently coerce value to an integer no matter what with some creative liberty
    pub fn coerce_int(&self) -> i64 {
        self.into()
        // match self{
        //     Value::String(s) => s.parse::<i64>().unwrap_or_default(),
        //     Value::Bool()
        //         _=>0
        // }
    }

    /// enforce strict integer conversion and throw error for any accuracy. Used by table iteration
    pub fn strict_int(&self) -> Result<i64, SiltError> {
        match self {
            Value::Number(f) => {
                if f.fract() == 0.0 {
                    Ok(*f as i64)
                } else {
                    Err(SiltError::CoerceInt)
                }
            }
            Value::Integer(i) => Ok(*i),
            Value::String(s) => s.parse::<i64>().map_err(|_| SiltError::CoerceInt),
            _ => Err(SiltError::CoerceInt),
        }
    }

    /// force this value to an integer in-place
    pub fn force_to_int(&mut self, n: i64) {
        *self = Value::Integer(n);
    }

    /// force this value to a number in-place
    pub fn force_to_num(&mut self, n: f64) {
        *self = Value::Number(n);
    }

    #[inline]
    pub fn increment(&mut self, value: &Value) -> Result<(), SiltError> {
        binary_self_op!(self, +=,+, value, Add)
        // match match (&mut *self, value) {
        //     (Value::Number(left), Value::Number(right)) => {
        //         *left += right;
        //         None
        //     }
        //     (Value::Integer(left), Value::Number(right)) => {
        //         Some(Value::Number((*left as f64) + right))
        //         // self.force_to_float(left as f64 + right);
        //     }

        //     _ => unreachable!(),
        // } {
        //     Some(v) => *self = v,
        //     None => {}
        // }
        // Ok(())
    }

    pub fn apply_userdata_mut<T: UserData, F, R>(
        &self,
        mc: &Mutation<'v>,
        apply: F,
    ) -> Result<R, SiltError>
    where
        F: FnOnce(&mut T) -> Result<R, SiltError>,
        R: ToLua<'v>,
    {
        if let Value::UserData(udw) = self {
            let mut borrowed = udw.borrow_mut(mc);
            return borrowed.downcast_mut(apply);
        }
        Err(SiltError::UDBadCall)
    }

    pub fn apply_userdata<T: UserData, F, R>(&self, apply: F) -> Result<R, SiltError>
    where
        F: FnOnce(&T) -> Result<R, SiltError>,
        R: ToLua<'v>,
    {
        if let Value::UserData(udw) = self {
            let borrowed = udw.borrow();
            return borrowed.downcast_ref(apply);
        }
        Err(SiltError::UDBadCall)
    }

}

impl PartialEq for Value<'_> {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Value::Integer(i), Value::Integer(j)) => i == j,
            (Value::Number(i), Value::Number(j)) => i == j,
            (Value::Bool(i), Value::Bool(j)) => i == j,
            (Value::Nil, Value::Nil) => true,
            (Value::String(i), Value::String(j)) => Gc::ptr_eq(*i, *j) || **i == **j,
            (Value::Infinity(i), Value::Infinity(j)) => i == j,
            (Value::NativeFunction(i), Value::NativeFunction(j)) => {
                // i == j
                i as *const _ == j as *const _

                // i.function as *const for<'a> fn(&'a mut Lua, Vec<Value<'a>>) -> Value<'a>
                //     == j.function as *const for<'a> fn(&'a mut Lua, Vec<Value<'a>>) -> Value<'a>
            }
            (Value::Function(i), Value::Function(j)) => Gc::ptr_eq(*i, *j), // Rc::ptr_eq(i, j),

            (Value::Table(i), Value::Table(j)) => Gc::ptr_eq(*i, *j),
            #[cfg(feature = "vector")]
            (Value::Vec2(i), Value::Vec2(j)) => i == j,
            #[cfg(feature = "vector")]
            (Value::Vec3(i), Value::Vec3(j)) => i == j,
            #[cfg(feature = "vector")]
            (Value::Vec4(i), Value::Vec4(j)) => i == j,
            #[cfg(feature = "vector")]
            (Value::Quat(i), Value::Quat(j)) => i == j,
            _ => false,
        }
    }
}


impl Hash for Value<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // Hash the payload, not just the discriminant. The old impl hashed only
        // `discriminant(self)`, so every `Integer`/`String`/etc. key collided into a
        // single bucket and `HashMap::get` degraded to an O(n) linear scan — making
        // every table access O(table size). This must stay consistent with `PartialEq`
        // (a == b ⇒ hash(a) == hash(b)); reference types hash by Gc identity to match
        // the `ptr_eq` comparisons.
        // A string key hashes as its cached hash alone, so `StrKey` (a `&str`
        // lookup) hashes the same without building a `LuaStr`.
        if let Value::String(s) = self {
            return state.write_u64(s.key_hash());
        }
        core::mem::discriminant(self).hash(state);
        match self {
            Value::Integer(i) => i.hash(state),
            Value::Number(n) => {
                // PartialEq compares floats with `==`, where 0.0 == -0.0 but their bit
                // patterns differ — normalize zero so equal keys hash equal.
                if *n == 0.0 {
                    0u64.hash(state)
                } else {
                    n.to_bits().hash(state)
                }
            }
            Value::Bool(b) => b.hash(state),
            Value::Infinity(b) => b.hash(state),
            Value::Table(t) => (Gc::as_ptr(*t) as usize).hash(state),
            Value::Function(f) => (Gc::as_ptr(*f) as usize).hash(state),
            Value::Closure(c) => (Gc::as_ptr(*c) as usize).hash(state),
            Value::NativeFunction(nf) => (Gc::as_ptr(*nf) as usize).hash(state),
            Value::UserData(u) => (Gc::as_ptr(*u) as usize).hash(state),
            // Nil (and vectors, which are exotic as keys) carry no extra key state
            // beyond the discriminant.
            _ => {}
        }
    }
}

impl Deref for Value<'_> {
    type Target = i64;
    fn deref(&self) -> &Self::Target {
        match self {
            Value::Integer(i) => &i,
            _ => &0,
        }
    }
}

/// Trait for types convertible from `Value`.
pub trait FromLua<'lua>: Sized {
    fn from_lua(val: &Value<'lua>, lua: &VM<'lua>, mc: &Mutation<'lua>) -> Result<Self, SiltError>;
}

// impl<'a, 'b> FromLua<'a> for Value<'a> {
//     fn from_lua(val: &Value<'a>, _: &VM<'a>) -> Result<Value<'a>, SiltError> {
//         Ok(val.to_owned())
//     }
// }

// impl<'lua, 'b, A> FromLua<'lua> for A
// where
//     A: From<Value<'lua>>,
// {
//     fn from_lua(val: &Value<'lua>, _: &VM<'lua>) -> Result<Self, SiltError> {
//         Ok(val.into())
//     }
// }

// impl<'a> From<&Value<'a>> for Value<'a> {
//     fn from(value: &Value<'a>) -> Self {
//         value.clone()
//     }
// }

// impl<'a> Into<Value<'a>> for &Value<'a> {
//     fn into(self) -> Self {
//         &self
//     }
// }

// impl<'a, A> Into<A> for &Value<'a> where A: Sized{
//     fn into(self) -> A {
//         (&*self).into()
//     }
// }
macro_rules! base_val {
    ($type:ty) => {
        impl FromLua<'_> for $type {
            fn from_lua(val: &Value<'_>, _: &VM<'_>, _: &Mutation<'_>) -> Result<Self, SiltError> {
                Ok(val.into())
            }
        }

        impl<'gc> FromLuaMulti<'gc> for $type {
            fn from_lua_multi(
                args: &[Value<'gc>],
                _: &VM<'gc>,
                _: &Mutation<'gc>,
            ) -> Result<Self, SiltError> {
                Ok(args.first().unwrap_or(&Value::Nil).into())
            }
        }

        // NOTE: no per-type `ToLuaMulti` here — scalars are covered by the blanket
        // `impl<T: ToLua> ToLuaMulti for T` (single value). A per-type impl would
        // conflict with that blanket.
    };
}
macro_rules! from_val {
    ($type:ty) => {
        impl From<Value<'_>> for $type {
            fn from(value: Value<'_>) -> Self {
                match value {
                    // TODO is this lossless conversion best?
                    Value::Number(f) => {
                        f.max(Self::MIN as f64).min(Self::MAX as f64).round() as Self
                    }

                    Value::Integer(i) => {
                        // Clamp in i128 so a wide unsigned MAX can't wrap: `Self::MAX
                        // as i64` overflows to -1 for u64/usize, which collapsed every
                        // value to -1 → u64::MAX.
                        let hi = (Self::MAX as i128).min(i64::MAX as i128);
                        (i as i128).max(Self::MIN as i128).min(hi) as Self
                    }
                    Value::Bool(b) => {
                        if b {
                            Self::MAX
                        } else {
                            0
                        }
                    }
                    _ => 0,
                }
            }
        }
        impl From<&Value<'_>> for $type {
            fn from(value: &Value<'_>) -> Self {
                match value {
                    // TODO is this lossless conversion best?
                    Value::Number(f) => {
                        (*f).max(Self::MIN as f64).min(Self::MAX as f64).round() as Self
                    }
                    Value::Integer(i) => {
                        // See the by-value arm: clamp in i128 to avoid Self::MAX wrap.
                        let hi = (Self::MAX as i128).min(i64::MAX as i128);
                        (*i as i128).max(Self::MIN as i128).min(hi) as Self
                    }
                    Value::Bool(b) => {
                        if *b {
                            Self::MAX
                        } else {
                            0
                        }
                    }
                    _ => 0,
                }
            }
        }
        base_val!($type);
    };
}

// macro_rules! str_op_str{
//     ($left:ident $op:tt $right:ident $enu:ident )=>{

// ========== convert i64 ==========
impl From<i64> for Value<'_> {
    fn from(value: i64) -> Self {
        Value::Integer(value)
    }
}

impl From<Value<'_>> for i64 {
    fn from(value: Value<'_>) -> i64 {
        match value {
            // TODO is this lossless conversion best?
            Value::Number(f) => f.max(Self::MIN as f64).min(i64::MAX as f64).round() as i64,
            Value::Integer(i) => i,
            // TODO Value::String()
            _ => 0,
        }
    }
}

impl From<&Value<'_>> for i64 {
    fn from(value: &Value<'_>) -> i64 {
        match value {
            // TODO is this lossless conversion best?
            Value::Number(f) => f.max(i64::MIN as f64).min(i64::MAX as f64).round() as i64,
            Value::Integer(i) => *i,
            // TODO Value::String()
            _ => 0,
        }
    }
}
impl From<&ExVal> for i64 {
    fn from(value: &ExVal) -> i64 {
        match value {
            // TODO is this lossless conversion best?
            ExVal::Number(f) => f.max(i64::MIN as f64).min(i64::MAX as f64).round() as i64,
            ExVal::Integer(i) => *i,
            // TODO Value::String()
            _ => 0,
        }
    }
}
impl From<ExVal> for i64 {
    fn from(value: ExVal) -> Self {
        match value {
            ExVal::Number(f) => f.max(i64::MIN as f64).min(i64::MAX as f64).round() as i64,
            ExVal::Integer(i) => i,
            // TODO Value::String()
            _ => 0,
        }
    }
}

base_val!(i64);

// ========== convert u8 ==========
impl From<u8> for Value<'_> {
    fn from(value: u8) -> Self {
        Value::Integer(value.into())
    }
}

from_val!(u8);

// ========== convert u16 ==========
impl From<u16> for Value<'_> {
    fn from(value: u16) -> Self {
        Value::Integer(value.into())
    }
}

from_val!(u16);

// ========== convert u32 ==========
impl From<u32> for Value<'_> {
    fn from(value: u32) -> Self {
        Value::Integer(value.into())
    }
}

from_val!(u32);

// ========== convert u64 ==========

impl From<u64> for Value<'_> {
    fn from(value: u64) -> Self {
        // Clamp values that EXCEED i64::MAX down (was `.max`, which forced small
        // values UP to i64::MAX).
        Value::Integer(value.min(i64::MAX as u64) as i64)
    }
}

from_val!(u64);

// ========== convert usize ==========

impl From<usize> for Value<'_> {
    fn from(value: usize) -> Self {
        // Clamp values that EXCEED i64::MAX down (was `.max`).
        Value::Integer(value.min(i64::MAX as usize) as i64)
    }
}

from_val!(usize);

// ========== convert i32 ==========
impl From<i32> for Value<'_> {
    fn from(value: i32) -> Self {
        Value::Integer(value.into())
    }
}

from_val!(i32);

// ========== convert f32 ==========
impl From<f32> for Value<'_> {
    fn from(value: f32) -> Self {
        Value::Number(value.into())
    }
}

impl From<Value<'_>> for f32 {
    fn from(value: Value<'_>) -> Self {
        match value {
            // clamp into f32's finite range: max(MIN) then min(MAX). The bounds
            // were previously swapped, collapsing every Number to f32::MIN.
            Value::Number(f) => f.max(f32::MIN as f64).min(f32::MAX as f64) as f32,
            Value::Integer(i) => i as f32,
            // TODO Value::String()
            _ => 0.,
        }
    }
}

impl From<&Value<'_>> for f32 {
    fn from(value: &Value<'_>) -> Self {
        match value {
            Value::Number(f) => (*f).max(f32::MIN as f64).min(f32::MAX as f64) as f32,
            Value::Integer(i) => *i as f32,
            // TODO Value::String()
            _ => 0.,
        }
    }
}

base_val!(f32);

// ========== convert f64 ==========
impl From<f64> for Value<'_> {
    fn from(value: f64) -> Self {
        Value::Number(value)
    }
}

impl From<Value<'_>> for f64 {
    fn from(value: Value<'_>) -> f64 {
        match value {
            Value::Number(f) => f,
            Value::Integer(i) => i as f64,
            // TODO Value::String()
            _ => 0.,
        }
    }
}

impl From<&Value<'_>> for f64 {
    fn from(value: &Value<'_>) -> f64 {
        match value {
            Value::Number(f) => *f,
            Value::Integer(i) => *i as f64,
            // TODO Value::String()
            _ => 0.,
        }
    }
}

base_val!(f64);

// ==================================

/// Note: this is intentionally similiar to FromLuaMulti for [T;N] with the differennce of no Value
/// slice to play with, thus slightly different syntax
impl<'f, T, const N: usize> FromLua<'f> for [T; N]
where
    T: Default,
    T: Copy,
    T: From<Value<'f>>,
{
    fn from_lua(val: &Value<'f>, _: &VM<'_>, _: &Mutation<'_>) -> Result<Self, SiltError> {
        Ok(match val {
            Value::Table(t) => t.borrow().to_array(),
            v => {
                let mut out = [T::default(); N];
                if N > 0 {
                    let vv = v.clone();
                    out[0] = T::from(vv);
                }
                out
            }
        })
    }
}

// ========== convert bool ==========
impl From<bool> for Value<'_> {
    fn from(value: bool) -> Self {
        Value::Bool(value)
    }
}

impl From<Value<'_>> for bool {
    fn from(value: Value<'_>) -> Self {
        match value {
            // TODO can we eval 0 as false or will that break too much?
            // Value::Number(f) => f!=0.,
            // Value::Integer(i) => 0!=0,
            Value::Bool(b) => b,
            Value::Nil => false,
            _ => true,
        }
    }
}

impl From<&Value<'_>> for bool {
    fn from(value: &Value<'_>) -> Self {
        match value {
            Value::Bool(b) => *b,
            Value::Nil => false,
            _ => true,
        }
    }
}

base_val!(bool);

// impl<'lua, 'b> FromLua<'lua> for i64 {
//     fn from_lua(val: &Value<'lua>, _: &VM<'lua>) -> Result<Self, SiltError> {
//         Ok(val.into())
//     }
// }

// ========== convert &str ==========


// ========== convert String ==========
impl From<Value<'_>> for String {
    fn from(val: Value) -> Self {
        // NOT to_string(): Value's Display quotes strings (`"foo"`), which would
        // leak the delimiters into host-side String values (native fn params,
        // texture/asset names, etc). coerce_string() yields the raw content.
        val.coerce_string()
    }
}
impl From<&Value<'_>> for String {
    fn from(val: &Value) -> Self {
        val.coerce_string()
    }
}
impl From<ExVal> for String {
    fn from(val: ExVal) -> Self {
        val.coerce_string()
    }
}
impl From<&ExVal> for String {
    fn from(val: &ExVal) -> Self {
        val.coerce_string()
    }
}

base_val!(String);

// impl<T> FromLuaMulti<'_> for Option<T>
// where
//     T: UserData,
// {
//     fn from_lua_multi(val: &[Value<'_>], _: &VM<'_>, _: &Mutation<'_>) -> Result<Self, SiltError> {
//         match val.first(){
//             Some(v)=>{
//                 if let Value::UserData(u)= v{
//                     u.borrow().
//                 }
//         Ok(val.first().unwrap_or(&Value::Nil).into())
//     }
// }

// ========== convert () ==========
impl From<()> for Value<'_> {
    fn from(_: ()) -> Self {
        Value::Nil
    }
}

// ========== convert table ==========

// TODO is this impossible?
// impl FromLua<'_> for Table<'_> {
//     fn from_lua(val: &Value<'_>, vm: &VM<'_>, _: &Mutation<'_>) -> Result<Self, SiltError> {
//         let v = match val {
//             Value::Table(t) => t.borrow(),
//             _ => vm.raw_table(),
//         };
//         Ok(v)
//     }
// }

// ==========  ==========
impl<'a> From<&Value<'a>> for Option<Value<'a>> {
    fn from(value: &Value<'a>) -> Self {
        match value {
            Value::Nil => None,
            a => Some(a.to_owned()),
        }
    }
}

// impl<'a> FromLua<'a> for Option<Value<'a>> {
//     fn from_lua(val: &Value<'a>, _: &VM<'a>, _: &Mutation<'a>) -> Result<Self, SiltError> {
//         Ok(val.into())
//     }
// }

impl<'a> FromLua<'a> for Value<'a> {
    fn from_lua(val: &Value<'a>, _: &VM<'a>, _: &Mutation<'a>) -> Result<Self, SiltError> {
        Ok(val.clone())
    }
}

impl<'a, T> FromLua<'a> for Option<T>
where
    T: FromLua<'a>,
{
    fn from_lua(val: &Value<'a>, vm: &VM<'a>, mc: &Mutation<'a>) -> Result<Self, SiltError> {
        Ok(match val {
            Value::Nil => None,
            v => Some(T::from_lua(v, vm, mc)?),
        })
    }
}
impl<'a, T> FromLua<'a> for Vec<T>
where
    T: FromLua<'a>,
    T: Default,
{
    fn from_lua(val: &Value<'a>, vm: &VM<'a>, mc: &Mutation<'a>) -> Result<Self, SiltError> {
        Ok(match val {
            Value::Nil => vec![],
            Value::Table(t) => t.borrow().to_vec(vm, mc),
            v => vec![T::from_lua(v, vm, mc)?],
        })
    }
}

impl<'a, A, B> FromLua<'a> for (A, B)
where
    A: FromLua<'a> + Default,
    B: FromLua<'a> + Default,
{
    fn from_lua(val: &Value<'a>, vm: &VM<'a>, mc: &Mutation<'a>) -> Result<Self, SiltError> {
        Ok(match val {
            Value::Nil => (A::default(), B::default()),
            Value::Table(t) => {
                let tt = t.borrow();
                (
                    tt.get_type::<_, A>(0, vm, mc),
                    tt.get_type::<_, B>(1, vm, mc),
                )
            }
            v => (A::from_lua(v, vm, mc)?, B::default()),
        })
    }
}

// impl From<Value<'_>> for &mut UserDataWrapper{
//     fn from(value: Value<'_>) -> Self {
//         if let Value::UserData(ud)=value {
//             ud.borrow_mut(mc)
//
//         }
//     }
// }

impl Eq for Value<'_> {}

pub trait ToLua<'a> {
    fn to_lua(self, lua: &VM<'a>, mc: &Mutation<'a>) -> Result<Value<'a>, SiltError>;
}

#[allow(unused_macros)]
macro_rules! to_lua {
    ($t:ty) => {
        impl<'a> ToLua<'a> for $t {
            fn to_lua(self, _: &VM<'a>, _: &Mutation<'a>) -> Result<Value<'a>, SiltError> {
                Ok(self.into())
            }
        }

        // impl<'a> ToLua<'a> for Result<$t, SiltError> {
        //     fn to_lua(self, _: &VM<'a>, _: &Mutation<'a>) -> Result<Value<'a>, SiltError> {
        //         match self {
        //             Err(e) => Err(e),
        //             Ok(v) => Ok(v.into()),
        //         }
        //     }
        // }
    };
}

// to_lua!(());

impl<'a, A> ToLua<'a> for A
where
    A: Into<Value<'a>>,
{
    fn to_lua(self, _: &VM<'a>, _: &Mutation<'a>) -> Result<Value<'a>, SiltError> {
        Ok(self.into())
    }
}

impl<'a> ToLua<'a> for Table<'a> {
    fn to_lua(self, _: &VM<'a>, mc: &Mutation<'a>) -> Result<Value<'a>, SiltError> {
        Ok(Value::Table(Gc::new(mc, RefLock::new(self))))
    }
}

// impl<'a, U> ToLua<'a> for U where U: UserData{
//     fn to_lua(self, vm: &mut VM<'a>, mc: &Mutation<'a>) -> Result<Value<'a>, SiltError> {
//
//         Ok(vm.create_userdata(mc, self))
//     }
// }

impl<'a, A> ToLua<'a> for Result<A, SiltError>
where
    A: ToLua<'a>,
{
    fn to_lua(self, vm: &VM<'a>, mc: &Mutation<'a>) -> Result<Value<'a>, SiltError> {
        match self {
            Err(e) => Err(e),
            Ok(v) => Ok(v.to_lua(vm, mc)?),
        }
    }
}

// impl<'a, I> ToLua<'a> for I
// where
//     I: IntoIterator<Item = A>,
//     A: Into<Value<'a>>,
// {
//     fn to_lua(self, _: &VM<'a>, _: &Mutation<'a>) -> Result<Value<'a>, SiltError> {
//
//         self.
//     }
// }

// impl<'a,I> ToLua<'a> for I
// where
//     I: IntoIterator,
//     I::Item: Into<Value<'a>>,
// {
//     fn to_lua(self, vm: &VM<'a>, mc: &Mutation<'a>) -> ValueResult<'a> {
//         // if self.len() == 0 {
//         //     return Ok(vm.new_table(mc));
//         // }
//         let mut t = vm.raw_table();
//         t.concat_array(self);
//         Ok(vm.wrap_table(mc, t))
//     }
// }

impl<'a, A> ToLua<'a> for Option<A>
where
    A: ToLua<'a>,
{
    fn to_lua(self, vm: &VM<'a>, mc: &Mutation<'a>) -> ValueResult<'a> {
        Ok(match self {
            Some(v) => v.to_lua(vm, mc)?,
            _ => Value::Nil,
        })
    }
}

impl<'a, T, const N: usize> ToLua<'a> for [T; N]
where
    T: Copy,
    T: Into<Value<'a>>,
{
    fn to_lua(self, vm: &VM<'a>, mc: &Mutation<'a>) -> ValueResult<'a> {
        if N == 0 {
            return Ok(vm.new_table(mc));
        }
        let mut t = vm.raw_table();
        t.concat_array(self);
        Ok(vm.wrap_table(mc, t))
        // [value; N]
    }
}

impl<'a, T> ToLua<'a> for Vec<T>
where
    // T: Copy,
    T: ToLua<'a>,
{
    fn to_lua(self, vm: &VM<'a>, mc: &Mutation<'a>) -> ValueResult<'a> {
        if self.is_empty() {
            return Ok(vm.new_table(mc));
        }
        let mut t = vm.raw_table();
        t.concat_complex_array(vm, mc, self);
        Ok(vm.wrap_table(mc, t))
    }
}

// ==================================
// NOTE: tuples deliberately do NOT implement `ToLua` (single value). They implement
// `ToLuaMulti` instead (spread — see below), matching Lua/mlua multi-return semantics.
// Keeping them out of `ToLua` is also what lets the blanket
// `impl<T: ToLua> ToLuaMulti for T` coexist with the tuple `ToLuaMulti` impls without
// a coherence conflict (a tuple can never satisfy `ToLua`, and orphan rules forbid a
// downstream impl). If you want a tuple as a table, build the table explicitly.

// impl<'a> ToLua<'a> for u8{
//     fn to_lua(self, vm: &VM<'a>, mc: &Mutation<'a>) -> ValueResult<'a> {
//         self.into()
//     }
// }

// impl<'a, T> From<(T, T)> for Value<'a>
// where
//     T: Into<Value<'a>>,
// {
//     fn from(value: (T, T)) -> Self {
//         Value::Number(value)
//     }
// }

// #[derive(Debug, Clone)]
// pub struct MultiValue<'lua>(Vec<Value<'lua>>);
type ValueResult<'a> = Result<Value<'a>, SiltError>;
type Values<'a> = Vec<Value<'a>>;
pub(crate) type ValuesResult<'a> = Result<Values<'a>, SiltError>;

pub trait ToLuaMulti<'a> {
    /// Collect into a `Vec<Value>` — used at the Rust boundary (`call_with_params`
    /// args, `call_fn` results handed back to Rust).
    fn to_lua_multi(self, lua: &VM<'a>, mc: &Mutation<'a>) -> ValuesResult<'a>;

    /// Convert into a `NativeReturn` for the VM-internal native-call path. The default
    /// collects into `Multi(Vec)`; the single-value blanket overrides this to `Single`
    /// so a scalar return doesn't allocate a Vec (the common fast path). (This is the
    /// seam a future push-based `push_multi` slots into — see PLAN §6.1.)
    fn to_native_return(
        self,
        lua: &VM<'a>,
        mc: &Mutation<'a>,
    ) -> Result<crate::function::NativeReturn<'a>, SiltError>
    where
        Self: Sized,
    {
        Ok(crate::function::NativeReturn::Multi(self.to_lua_multi(lua, mc)?))
    }
}

/// Blanket: any single value (`ToLua`) is a one-element multi. Tuples deliberately do
/// NOT implement `ToLua`, so the explicit tuple spread impls below don't collide with
/// this blanket — orphan rules make `(A, B): ToLua` provably false. Collections
/// (`Vec`, `[T; N]`) go through their `ToLua`→table impls and land here as one table.
impl<'a, T> ToLuaMulti<'a> for T
where
    T: ToLua<'a>,
{
    fn to_lua_multi(self, lua: &VM<'a>, mc: &Mutation<'a>) -> ValuesResult<'a> {
        Ok(vec![self.to_lua(lua, mc)?])
    }

    fn to_native_return(
        self,
        lua: &VM<'a>,
        mc: &Mutation<'a>,
    ) -> Result<crate::function::NativeReturn<'a>, SiltError> {
        Ok(crate::function::NativeReturn::Single(self.to_lua(lua, mc)?))
    }
}

// NOTE: `()` and `Vec<()>` are already `ToLua` (unit → nil), so they're covered by
// the blanket above and must NOT have their own `ToLuaMulti` impl (it would conflict).

// impl<'a> ToLuaMulti<'a> for Vec<()> {
//     fn to_lua_multi<'e>(self, _: &VM<'a>, _: &Mutation<'e>) -> ValuesResult<'a> {
//         Ok(vec![])
//     }
// }

// impl<'a, A> ToLuaMulti<'a> for A
// where
//     A: Into<Value<'a>> ,
// {
//     fn to_lua_multi<'e>(self, _: &VM<'a>, _: &Mutation<'e>) -> ValuesResult<'a> {
//         Ok(vec![self.into()])
//     }
// }

impl<'a, A, B> ToLuaMulti<'a> for (A, B)
where
    A: Into<Value<'a>>,
    B: Into<Value<'a>>,
{
    fn to_lua_multi<'e>(self, _: &VM<'a>, _: &Mutation<'e>) -> ValuesResult<'a> {
        Ok(vec![self.0.into(), self.1.into()])
    }
}

impl<'a, A, B, C> ToLuaMulti<'a> for (A, B, C)
where
    A: Into<Value<'a>>,
    B: Into<Value<'a>>,
    C: Into<Value<'a>>,
{
    fn to_lua_multi<'e>(self, _: &VM<'a>, _: &Mutation<'e>) -> ValuesResult<'a> {
        Ok(vec![self.0.into(), self.1.into(), self.2.into()])
    }
}

impl<'a, A, B, C, D> ToLuaMulti<'a> for (A, B, C, D)
where
    A: Into<Value<'a>>,
    B: Into<Value<'a>>,
    C: Into<Value<'a>>,
    D: Into<Value<'a>>,
{
    fn to_lua_multi<'e>(self, _: &VM<'a>, _: &Mutation<'e>) -> ValuesResult<'a> {
        Ok(vec![
            self.0.into(),
            self.1.into(),
            self.2.into(),
            self.3.into(),
        ])
    }
}

impl<'a, A, B, C, D, E> ToLuaMulti<'a> for (A, B, C, D, E)
where
    A: Into<Value<'a>>,
    B: Into<Value<'a>>,
    C: Into<Value<'a>>,
    D: Into<Value<'a>>,
    E: Into<Value<'a>>,
{
    fn to_lua_multi<'e>(self, _: &VM<'a>, _: &Mutation<'e>) -> ValuesResult<'a> {
        Ok(vec![
            self.0.into(),
            self.1.into(),
            self.2.into(),
            self.3.into(),
            self.4.into(),
        ])
    }
}

pub trait Hkt {
    type This<'a>;
}

pub trait FromLuaMulti<'gc>: Sized {
    // type Output;
    fn from_lua_multi(
        args: &[Value<'gc>],
        lua: &VM<'gc>,
        mc: &Mutation<'gc>,
    ) -> Result<Self, SiltError>; //Self::Output
}

/// Trait for types that can borrow from the input slice with the same lifetime
pub trait FromLuaMultiBorrow<'gc>: Sized {
    type Output;
    fn from_lua_multi_borrow<'a>(
        args: &'a [Value<'gc>],
        lua: &VM<'gc>,
        mc: &Mutation<'gc>,
    ) -> Result<Self::Output, SiltError>;
}

// TODO how to return... the same args again?
// impl<'a,'c> FromLuaMulti<'a> for &'c [Value<'a>]{
//     fn from_lua_multi<'b>(
//         args: &'b [Value<'a>],
//         lua: &VM<'a>,
//         mc: &Mutation<'a>,
//     ) -> Result<Self, SiltError> {
//         Ok(args)
//     }
// }

// impl<'gc> FromLuaMulti<'gc> for Vec<Value<'gc>> {
//     fn from_lua_multi(
//         args: &[Value<'gc>],
//         _: &VM<'gc>,
//         _: &Mutation<'gc>,
//     ) -> Result<Self, SiltError> {
//         Ok(args.to_vec())
//     }
// }

// impl<'gc> FromLuaMulti<'gc> for &'_ [Value<'gc>] {
//     fn from_lua_multi<'a>(
//         args: &'a [Value<'gc>],
//         _: &VM<'gc>,
//         _: &Mutation<'gc>,
//     ) -> Result<Self, SiltError>
//     where
//         Self: 'a,
//     {
//         Ok(args)
//     }
// }

// impl<'gc> FromLuaMulti<'gc> for () {
//     type Args<'a> = Self where 'gc: 'a;
//
//     fn from_lua_multi<'a>(_: &'a [Value<'gc>], _: &VM<'gc>, _: &Mutation<'gc>) -> Result<Self::Args<'a>, SiltError> where 'gc: 'a {
//         Ok(())
//     }
// }
//

impl<'gc> FromLuaMulti<'gc> for () {
    fn from_lua_multi(_: &[Value<'gc>], _: &VM<'gc>, _: &Mutation<'gc>) -> Result<Self, SiltError> {
        Ok(())
    }
}

impl<'gc> FromLuaMulti<'gc> for Value<'gc> {
    fn from_lua_multi(
        args: &[Value<'gc>],
        _vm: &VM<'gc>,
        _mc: &Mutation<'gc>,
    ) -> Result<Self, SiltError> {
        Ok(args.first().unwrap_or(&Value::Nil).clone())
    }
}

/// The first argument, by value. `FromLuaMulti` cannot hand out a borrow of the
/// argument slice (its signature ties nothing to that lifetime), so this holds a
/// clone — a `Value` clone is a tag + pointer copy, not a deep copy.
pub struct ValueRef<'gc>(Value<'gc>);

impl<'gc> Deref for ValueRef<'gc> {
    type Target = Value<'gc>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<'gc> FromLuaMulti<'gc> for ValueRef<'gc> {
    fn from_lua_multi(
        args: &[Value<'gc>],
        _vm: &VM<'gc>,
        _mc: &Mutation<'gc>,
    ) -> Result<Self, SiltError> {
        Ok(ValueRef(args.first().cloned().unwrap_or(Value::Nil)))
    }
}

impl<'gc, T> FromLuaMulti<'gc> for Option<T>
where
    T: FromLua<'gc>,
{
    fn from_lua_multi(
        args: &[Value<'gc>],
        vm: &VM<'gc>,
        mc: &Mutation<'gc>,
    ) -> Result<Self, SiltError> {
        if let Some(v) = args.first() {
            if let Value::Nil = v {
            } else {
                return Ok(Some(T::from_lua(v, vm, mc)?));
            }
        }
        Ok(None)
    }
}

// // The struct to hold the slice pointers
// pub struct VariadicRaw<'a, 'gc> {
//     start: *const Value<'gc>,
//     len: usize,
//     // ensuring the wrapper itself is temporary.
//     _marker: PhantomData<&'a [Value<'gc>]>,
// }
//
//
// impl<'a, 'gc> Deref for VariadicRaw<'a, 'gc> {
//     type Target = [Value<'gc>];
//
//     fn deref(&self) -> &Self::Target {
//         // SAFETY:
//         // 1. The memory is valid for the duration of 'a, guaranteed by the caller
//         //    (the 'a lifetime comes from the input slice, which requires 'gc >= 'a).
//         // 2. The pointer is non-null and the length is correct as set during creation.
//         unsafe {
//             std::slice::from_raw_parts(self.start, self.len)
//         }
//     }
// }

/// All of a native function's arguments (`...`). Derefs to `[Value]`, so
/// `args.len()`, `args.iter()` and indexing work. Owns its values for the same
/// reason as [`ValueRef`]; the `'a` parameter is kept so existing
/// `Variadic<'_, 'gc>` spellings still compile.
pub struct Variadic<'a, 'gc> {
    values: Vec<Value<'gc>>,
    _marker: PhantomData<&'a ()>,
}

impl<'a, 'gc> Deref for Variadic<'a, 'gc> {
    type Target = [Value<'gc>];

    fn deref(&self) -> &Self::Target {
        &self.values
    }
}

impl<'a, 'gc> IntoIterator for Variadic<'a, 'gc> {
    type Item = Value<'gc>;
    type IntoIter = std::vec::IntoIter<Value<'gc>>;

    fn into_iter(self) -> Self::IntoIter {
        self.values.into_iter()
    }
}

impl<'b, 'a, 'gc> IntoIterator for &'b Variadic<'a, 'gc> {
    type Item = &'b Value<'gc>;
    type IntoIter = std::slice::Iter<'b, Value<'gc>>;

    fn into_iter(self) -> Self::IntoIter {
        self.values.iter()
    }
}

impl<'a, 'gc> FromLuaMulti<'gc> for Variadic<'a, 'gc> {
    fn from_lua_multi(
        args: &[Value<'gc>],
        _vm: &VM<'gc>,
        _mc: &Mutation<'gc>,
    ) -> Result<Self, SiltError> {
        Ok(Variadic {
            values: args.to_vec(),
            _marker: PhantomData,
        })
    }
}

//
// // Implement IntoIterator for the wrapper
// impl<'a, 'gc> IntoIterator for VariadicArgs<'a, 'gc> {
//     type Item = &'a Value<'gc>;
//     type IntoIter = VariadicIter<'a, 'gc>;
//
//     fn into_iter(self) -> Self::IntoIter {
//         let slice = self.deref();
//         VariadicIter {
//             current: slice.as_ptr(),
//             // Calculate the pointer to one past the end for termination
//             end: unsafe { slice.as_ptr().add(slice.len()) },
//             _marker: PhantomData,
//         }
//     }
// }

impl<'gc> FromLuaMultiBorrow<'gc> for &Value<'gc> {
    type Output = ValueRef<'gc>;
    fn from_lua_multi_borrow<'a>(
        args: &'a [Value<'gc>],
        _vm: &VM<'gc>,
        _mc: &Mutation<'gc>,
    ) -> Result<Self::Output, SiltError> {
        Ok(ValueRef(args.first().cloned().unwrap_or(Value::Nil)))
    }
}

impl<'gc> FromLuaMultiBorrow<'gc> for ValueRef<'gc> {
    type Output = ValueRef<'gc>;
    fn from_lua_multi_borrow<'a>(
        args: &'a [Value<'gc>],
        _vm: &VM<'gc>,
        _mc: &Mutation<'gc>,
    ) -> Result<Self::Output, SiltError> {
        Ok(ValueRef(args.first().cloned().unwrap_or(Value::Nil)))
    }
}

impl<'gc, T1> FromLuaMulti<'gc> for (T1,)
where
    T1: FromLua<'gc>,
{
    fn from_lua_multi(
        args: &[Value<'gc>],
        vm: &VM<'gc>,
        mc: &Mutation<'gc>,
    ) -> Result<Self, SiltError> {
        Ok((T1::from_lua(args.first().unwrap_or(&Value::Nil), vm, mc)?,))
    }
}

// impl<'gc, T1> FromLuaMultiBorrow<'gc> for (T1,)
// where
//     T1: FromLuaMultiBorrow<'gc>,
// {
//     type Output<'a> = (T1,);
//     fn from_lua_multi_borrow<'a>(
//         args: &'a [Value<'gc>],
//         vm: &VM<'gc>,
//         mc: &Mutation<'gc>,
//     ) -> Result<Self::Output<'a>, SiltError> {
//         Ok((T1::from_lua_multi_borrow(args, vm, mc)?,))
//     }
// }
//

impl<'gc, T> FromLuaMulti<'gc> for Vec<T>
where
    T: FromLua<'gc>,
{
    fn from_lua_multi(
        args: &[Value<'gc>],
        vm: &VM<'gc>,
        mc: &Mutation<'gc>,
    ) -> Result<Self, SiltError> {
        let mut result = Vec::new();
        for arg in args {
            result.push(T::from_lua(arg, vm, mc)?);
        }
        Ok(result)
    }
}

impl<'gc, T, const N: usize> FromLuaMulti<'gc> for [T; N]
where
    T: FromLua<'gc>,
    T: Default,
    T: Copy,
    T: From<Value<'gc>>,
{
    fn from_lua_multi(
        args: &[Value<'gc>],
        _: &VM<'gc>,
        _: &Mutation<'gc>,
    ) -> Result<Self, SiltError> {
        if let Some(val) = args.first() {
            match val {
                Value::Table(t) => Ok(t.borrow().to_array()),
                _ => {
                    let mut t = args.iter();
                    let mut out: [T; N] = [T::default(); N];
                    for o in out.iter_mut() {
                        *o = if let Some(tt) = t.next() {
                            T::from(tt.clone())
                            // T::try_from(tt.1).unwrap_or_default()
                        } else {
                            T::default()
                        }
                    }
                    Ok(out)
                }
            }
        } else {
            Ok([T::default(); N])
        }
    }
}

impl<'gc, A, B> FromLuaMulti<'gc> for (A, B)
where
    A: FromLua<'gc>,
    B: FromLua<'gc>,
{
    fn from_lua_multi(
        args: &[Value<'gc>],
        vm: &VM<'gc>,
        mc: &Mutation<'gc>,
    ) -> Result<Self, SiltError> {
        Ok((
            A::from_lua(args.get(0).unwrap_or(&Value::Nil), vm, mc)?,
            B::from_lua(args.get(1).unwrap_or(&Value::Nil), vm, mc)?,
        ))
    }
}

impl<'gc, A, B, C> FromLuaMulti<'gc> for (A, B, C)
where
    A: FromLua<'gc>,
    B: FromLua<'gc>,
    C: FromLua<'gc>,
{
    fn from_lua_multi(
        args: &[Value<'gc>],
        vm: &VM<'gc>,
        mc: &Mutation<'gc>,
    ) -> Result<Self, SiltError> {
        Ok((
            A::from_lua(args.first().unwrap_or(&Value::Nil), vm, mc)?,
            B::from_lua(args.get(1).unwrap_or(&Value::Nil), vm, mc)?,
            C::from_lua(args.get(2).unwrap_or(&Value::Nil), vm, mc)?,
        ))
    }
}

impl<'gc, A, B, C, D> FromLuaMulti<'gc> for (A, B, C, D)
where
    A: FromLua<'gc>,
    B: FromLua<'gc>,
    C: FromLua<'gc>,
    D: FromLua<'gc>,
{
    fn from_lua_multi(
        args: &[Value<'gc>],
        vm: &VM<'gc>,
        mc: &Mutation<'gc>,
    ) -> Result<Self, SiltError> {
        Ok((
            A::from_lua(args.first().unwrap_or(&Value::Nil), vm, mc)?,
            B::from_lua(args.get(1).unwrap_or(&Value::Nil), vm, mc)?,
            C::from_lua(args.get(2).unwrap_or(&Value::Nil), vm, mc)?,
            D::from_lua(args.get(3).unwrap_or(&Value::Nil), vm, mc)?,
        ))
    }
}

impl<'gc, A, B, C, D, E> FromLuaMulti<'gc> for (A, B, C, D, E)
where
    A: FromLua<'gc>,
    B: FromLua<'gc>,
    C: FromLua<'gc>,
    D: FromLua<'gc>,
    E: FromLua<'gc>,
{
    fn from_lua_multi(
        args: &[Value<'gc>],
        vm: &VM<'gc>,
        mc: &Mutation<'gc>,
    ) -> Result<Self, SiltError> {
        Ok((
            A::from_lua(args.first().unwrap_or(&Value::Nil), vm, mc)?,
            B::from_lua(args.get(1).unwrap_or(&Value::Nil), vm, mc)?,
            C::from_lua(args.get(2).unwrap_or(&Value::Nil), vm, mc)?,
            D::from_lua(args.get(3).unwrap_or(&Value::Nil), vm, mc)?,
            E::from_lua(args.get(4).unwrap_or(&Value::Nil), vm, mc)?,
        ))
    }
}

impl<'gc, A, B, C, D, E, F> FromLuaMulti<'gc> for (A, B, C, D, E, F)
where
    A: FromLua<'gc>,
    B: FromLua<'gc>,
    C: FromLua<'gc>,
    D: FromLua<'gc>,
    E: FromLua<'gc>,
    F: FromLua<'gc>,
{
    fn from_lua_multi(
        args: &[Value<'gc>],
        vm: &VM<'gc>,
        mc: &Mutation<'gc>,
    ) -> Result<Self, SiltError> {
        Ok((
            A::from_lua(args.first().unwrap_or(&Value::Nil), vm, mc)?,
            B::from_lua(args.get(1).unwrap_or(&Value::Nil), vm, mc)?,
            C::from_lua(args.get(2).unwrap_or(&Value::Nil), vm, mc)?,
            D::from_lua(args.get(3).unwrap_or(&Value::Nil), vm, mc)?,
            E::from_lua(args.get(4).unwrap_or(&Value::Nil), vm, mc)?,
            F::from_lua(args.get(5).unwrap_or(&Value::Nil), vm, mc)?,
        ))
    }
}
impl<'gc, A, B, C, D, E, F, G> FromLuaMulti<'gc> for (A, B, C, D, E, F, G)
where
    A: FromLua<'gc>,
    B: FromLua<'gc>,
    C: FromLua<'gc>,
    D: FromLua<'gc>,
    E: FromLua<'gc>,
    F: FromLua<'gc>,
    G: FromLua<'gc>,
{
    fn from_lua_multi(
        args: &[Value<'gc>],
        vm: &VM<'gc>,
        mc: &Mutation<'gc>,
    ) -> Result<Self, SiltError> {
        Ok((
            A::from_lua(args.first().unwrap_or(&Value::Nil), vm, mc)?,
            B::from_lua(args.get(1).unwrap_or(&Value::Nil), vm, mc)?,
            C::from_lua(args.get(2).unwrap_or(&Value::Nil), vm, mc)?,
            D::from_lua(args.get(3).unwrap_or(&Value::Nil), vm, mc)?,
            E::from_lua(args.get(4).unwrap_or(&Value::Nil), vm, mc)?,
            F::from_lua(args.get(5).unwrap_or(&Value::Nil), vm, mc)?,
            G::from_lua(args.get(6).unwrap_or(&Value::Nil), vm, mc)?,
        ))
    }
}

// pub trait FromLuaMulti<'lua>: Sized {
//     fn from_lua_multi(values: MultiValue<'lua>, lua: &'lua VM) -> Result<Self, SiltError>;
// }

// pub trait FromValue: Sized {
//     fn from_value(value: Value) -> Result<Self, SiltError>;
// }
// pub struct Variadic<'a, 'gc, T> {
//     values: Iter<'a, Value<'gc>>,
//     _phantom: std::marker::PhantomData<T>,
// }
//
// impl<'a, 'gc, T> Variadic<'a, 'gc, T>
// where
//     T: FromLua<'gc>,
// {
//     pub fn new(iter: Iter<'a, Value<'gc>>) -> Self {
//         Variadic {
//             values: iter,
//             _phantom: std::marker::PhantomData,
//         }
//     }
//
//     /// Get the number of remaining values
//     pub fn len(&self) -> usize {
//         self.values.len()
//     }
//
//     /// Check if there are no remaining values
//     pub fn is_empty(&self) -> bool {
//         self.values.len() == 0
//     }
//
//     /// Convert all remaining values to a Vec<T>
//     pub fn collect(self, vm: &VM<'gc>, mc: &Mutation<'gc>) -> Result<Vec<T>, SiltError> {
//         let mut result = Vec::new();
//     for value in self.values {
//         result.push(T::from_lua(value, vm, mc)?);
//     }
//     Ok(result)
// }
//
// /// Get the next value as type T
// pub fn next(&mut self, vm: &VM<'gc>, mc: &Mutation<'gc>) -> Option<Result<T, SiltError>> {
//     self.values.next().map(|value| T::from_lua(value, vm, mc))
// }
//
// /// Peek at the next value without consuming it
// pub fn peek(&self) -> Option<&Value<'gc>> {
//     self.values.as_slice().first()
// }
//
// /// Get a specific value by index as type T
// pub fn get(
//     &self,
//     index: usize,
//     vm: &VM<'gc>,
//     mc: &Mutation<'gc>,
// ) -> Option<Result<T, SiltError>> {
//     self.values
//         .as_slice()
//         .get(index)
//         .map(|value| T::from_lua(value, vm, mc))
// }
//
// /// Skip the next n values
// pub fn skip(&mut self, n: usize) {
//     for _ in 0..n {
//         if self.values.next().is_none() {
//             break;
//         }
//     }
// }
//
// /// Get the remaining values as a slice
// pub fn as_slice(&self) -> &[Value<'gc>] {
//     self.values.as_slice()
// }
// }

// impl<'a, 'gc> Iterator for Variadic<'a, 'gc, Value<'gc>> {
//     type Item = &'a Value<'gc>;
//
//     fn next(&mut self) -> Option<Self::Item> {
//         self.values.next()
//     }
//
//     fn size_hint(&self) -> (usize, Option<usize>) {
//         self.values.size_hint()
//     }
// }
//
// impl<'a, 'gc> ExactSizeIterator for Variadic<'a, 'gc, Value<'gc>> {
//     fn len(&self) -> usize {
//         self.values.len()
//     }
// }

// ---- vector conversions (feature `vector`) ---------------------------------
// `ToLua`/`FromLua` for the silt wrappers AND the raw `glam` types, so userdata field
// getters/setters (and embedder code) can produce/consume vectors with zero ceremony:
//   fields.add_field_method_get("pos", |_,_,e| Ok(e.pos));            // glam::Vec3 -> Value
//   fields.add_field_method_set("pos", |_,_,e, v: glam::Vec3| ...);   // Value -> glam::Vec3
// These are the entity-interop glue (no coercion metamethod needed).
#[cfg(feature = "vector")]
mod vector_conversions {
    use super::*;

    macro_rules! vec_conv {
        ($wrap:ident, $glam:ty, $variant:ident, $tyname:expr) => {
            impl<'a> ToLua<'a> for $wrap {
                fn to_lua(self, _: &VM<'a>, _: &Mutation<'a>) -> Result<Value<'a>, SiltError> {
                    Ok(Value::$variant(self))
                }
            }
            impl<'a> ToLua<'a> for $glam {
                fn to_lua(self, _: &VM<'a>, _: &Mutation<'a>) -> Result<Value<'a>, SiltError> {
                    Ok(Value::$variant($wrap(self)))
                }
            }
            impl<'a> FromLua<'a> for $wrap {
                fn from_lua(
                    val: &Value<'a>,
                    _: &VM<'a>,
                    _: &Mutation<'a>,
                ) -> Result<Self, SiltError> {
                    match val {
                        Value::$variant(v) => Ok(*v),
                        other => Err(SiltError::Custom(format!(
                            "expected {}, got {}",
                            $tyname,
                            other.type_name()
                        ))),
                    }
                }
            }
            impl<'a> FromLua<'a> for $glam {
                fn from_lua(
                    val: &Value<'a>,
                    _: &VM<'a>,
                    _: &Mutation<'a>,
                ) -> Result<Self, SiltError> {
                    match val {
                        Value::$variant(v) => Ok(v.0),
                        other => Err(SiltError::Custom(format!(
                            "expected {}, got {}",
                            $tyname,
                            other.type_name()
                        ))),
                    }
                }
            }
        };
    }

    vec_conv!(Vec2, glam::Vec2, Vec2, "vec2");
    vec_conv!(Vec3, glam::Vec3, Vec3, "vec3");
    vec_conv!(Vec4, glam::Vec4, Vec4, "vec4");
    vec_conv!(Quat, glam::Quat, Quat, "quat");
}

impl<'v> Value<'v> {
    /// The string contents, if this is a string.
    #[inline]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s.as_str()),
            _ => None,
        }
    }
}

impl<'v> hashbrown::Equivalent<Value<'v>> for StrKey<'_> {
    #[inline]
    fn equivalent(&self, key: &Value<'v>) -> bool {
        matches!(key, Value::String(s) if s.key_hash() == self.hash && s.as_str() == self.s)
    }
}
