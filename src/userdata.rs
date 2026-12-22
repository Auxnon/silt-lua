use core::f64;
use std::{
    any::{Any, TypeId},
    collections::HashMap,
    error::Error,
    marker::PhantomData,
    rc::Rc,
    sync::{Arc, Mutex, Weak},
};

use crate::hash::{FxBuild, FxMap, TypeIdMap};
use crate::lstr::{hash_str, LuaStr, StrKey};

// use colored::Colorize;
use gc_arena::{Collect, Gc, Mutation};

use crate::{
    code::OpCode,
    error::SiltError,
    function::{NativeFunctionRaw, NativeResult, NativeReturn, WrappedFn},
    lua::VM,
    value::{FromLua, FromLuaMulti, ToLua, Value, Variadic},
};

/// Result type for Lua operations
pub type InnerResult<'gc> = Result<Value<'gc>, SiltError>;
pub type ToInnerResult<'gc, V> = V;

/// Trait for Rust types that can be used as Lua UserData
pub trait UserData: Sized + Send + 'static {
    /// Returns a unique type name for this UserData type
    fn type_name() -> &'static str;

    /// Register methods for this UserData type
    fn add_methods<'gc, M: UserDataMethods<'gc, Self>>(_: &mut M) {}

    /// Register fields for this UserData type
    fn add_fields<'gc, F: UserDataFields<'gc, Self>>(_: &mut F) {}

    /// Get a unique identifier for this UserData instance
    fn get_id(&self) -> usize;
}

// Simplified method signature that avoids complex lifetime issues.
// `Rc` (not `Box`) so a stored closure can be cloned out of the registry, releasing
// the `&VM` borrow, and then invoked with `&mut VM` — the closure needs `&mut VM`
// but lives inside `VM.userdata_registry`, so a direct call would be a self-borrow.
pub type UserDataMethodClosure<'gc> =
    Rc<dyn Fn(&mut VM<'gc>, &Mutation<'gc>, &[Value<'gc>]) -> InnerResult<'gc> + 'gc>;

pub trait MethodHandler<'gc, T, A, R> {
    fn call_method<'a>(
        &self,
        vm: &mut VM<'gc>,
        mc: &Mutation<'gc>,
        userdata: Option<&mut T>,
        args: &'a [Value<'gc>],
    ) -> Result<R, SiltError>;
}

impl<'gc, T, A, R, F> MethodHandler<'gc, T, A, R> for F
where
    A: FromLuaMulti<'gc>,
    R: ToLua<'gc>,
    // We bind the closure here.
    // Note: If you still get static errors here, see step 4 below.
    F: Fn(
            &mut VM<'gc>,
            &Mutation<'gc>,
            Option<&mut T>,
            A,
            // <A as FromLuaMulti<'gc>>::Output,
        ) -> Result<R, SiltError>
        + 'gc,
{
    fn call_method<'a>(
        &self,
        vm: &mut VM<'gc>,
        mc: &Mutation<'gc>,
        userdata: Option<&mut T>,
        args: &'a [Value<'gc>],
    ) -> Result<R, SiltError> {
        // 1. Perform conversion using the lifetime 'a from the arguments
        let converted_args = A::from_lua_multi(args, vm, mc)?;

        // 2. Call the closure
        (self)(vm, mc, userdata, converted_args)
    }
}

/// Trait for registering methods on UserData types
pub trait UserDataMethods<'gc, T: UserData> {
    /// Add a metamethod to this UserData type
    fn add_meta_method<M, A, R, F>(&mut self, name: M, closure: F)
    where
        M: Into<MetaMethod>,
        A: FromLuaMulti<'gc>,
        R: ToLua<'gc>,
        F: Fn(&mut VM<'gc>, &Mutation<'gc>, Option<&mut T>, A) -> Result<R, SiltError> + 'gc;
    /// Add a method that can mutate the UserData
    fn add_method_mut<A, R, F>(&mut self, name: &str, closure: F)
    where
        A: FromLuaMulti<'gc>,
        R: ToLua<'gc>,
        F: Fn(
                &mut VM<'gc>,
                &Mutation<'gc>,
                Option<&mut T>,
                A, // <A as FromLuaMulti<'gc>>::Output,
            ) -> Result<R, SiltError>
            + 'gc;
    // F: MethodHandler<'gc, T, A, R> + 'gc;

    /// Add a method that doesn't mutate the UserData
    fn add_method<A, R, F>(&mut self, name: &str, closure: F)
    where
        A: FromLuaMulti<'gc>,
        R: ToLua<'gc>,
        F: Fn(&mut VM<'gc>, &Mutation<'gc>, Option<&mut T>, A) -> Result<R, SiltError> + 'gc;
    // F: MethodHandler<'gc, T, A, R> + 'gc;
}

/// Trait for registering fields on UserData types
pub trait UserDataFields<'gc, T: UserData> {
    /// Add a field getter
    fn add_field_method_get<F, R>(&mut self, name: &str, closure: F)
    where
        R: ToLua<'gc>,
        F: Fn(&VM<'gc>, &Mutation<'gc>, &T) -> ToInnerResult<'gc, R> + 'static;

    /// Add a field setter
    fn add_field_method_set<F, V, R>(&mut self, name: &str, closure: F)
    where
        V: FromLua<'gc>,
        R: ToLua<'gc>,
        F: Fn(&VM<'gc>, &Mutation<'gc>, &mut T, V) -> ToInnerResult<'gc, R> + 'static;
}

/// Function pointer for calling a method on a UserData instance
pub type UserDataMethodFn<'gc, T> =
    fn(&VM<'gc>, &Mutation<'gc>, &mut T, Vec<Value<'gc>>) -> InnerResult<'gc>;

/// Function pointer for getting a field from a UserData instance  
pub type UserDataGetterFn<'gc, T> = dyn Fn(&VM<'gc>, &Mutation<'gc>, &T) -> InnerResult<'gc> + 'gc;

/// Function pointer for setting a field on a UserData instance
pub type UserDataSetterFn<'gc, T> =
    dyn Fn(&VM<'gc>, &Mutation<'gc>, &mut T, Value<'gc>) -> InnerResult<'gc> + 'gc;

/// Trait object for type-erased UserData methods
pub trait UserDataMapTraitObj<'gc>: 'gc {
    // fn call_method(
    //     &self,
    //     vm: &VM<'gc>,
    //     mc: &Mutation<'gc>,
    //     ud: &mut UserDataWrapper,
    //     name: &str,
    //     args: Vec<Value<'gc>>,
    // ) -> InnerResult<'gc>;
    fn call_meta_method(
        &self,
        vm: &VM<'gc>,
        mc: &Mutation<'gc>,
        ud: &mut UserDataWrapper,
        index: usize,
        args: Vec<Value<'gc>>,
    ) -> InnerResult<'gc>;
    /// Clone out the metamethod closure at `index` (a cheap `Rc` clone) so the caller
    /// can drop its borrow on the registry before invoking it with `&mut VM`.
    fn get_meta_method(&self, index: usize) -> Option<UserDataMethodClosure<'gc>>;
    /// Mark the `Gc` method values this map holds (see `create_method_function`).
    fn trace(&self, cc: &gc_arena::Collection);
    fn get_field(
        &self,
        vm: &VM<'gc>,
        mc: &Mutation<'gc>,
        ud: &UserDataWrapper,
        name: &str,
    ) -> InnerResult<'gc>;
    fn set_field(
        &self,
        vm: &VM<'gc>,
        mc: &Mutation<'gc>,
        ud: &mut UserDataWrapper,
        name: &str,
        value: Value<'gc>,
    ) -> InnerResult<'gc>;
    /// `get_field` with the name's hash already known (a string constant carries
    /// it), which is how the VM calls in: no hashing of the name per access.
    fn get_field_key(
        &self,
        vm: &VM<'gc>,
        mc: &Mutation<'gc>,
        ud: &UserDataWrapper,
        key: StrKey<'_>,
    ) -> InnerResult<'gc>;
    /// `set_field` with the name's hash already known.
    fn set_field_key(
        &self,
        vm: &VM<'gc>,
        mc: &Mutation<'gc>,
        ud: &UserDataWrapper,
        key: StrKey<'_>,
        value: Value<'gc>,
    ) -> InnerResult<'gc>;
}

/// A userdata method as the VM calls it: `(vm, mc, [self, args…])`.
type NativeMethod<'gc> =
    Box<dyn Fn(&mut VM<'gc>, &Mutation<'gc>, &[Value<'gc>]) -> NativeResult<'gc> + 'gc>;

/// A registered member name with its hash (the same hash a `LuaStr` caches, so a
/// lookup by a script's string constant needs no hashing).
struct NameKey {
    hash: u64,
    name: Box<str>,
}

impl NameKey {
    fn new(name: &str) -> Self {
        NameKey { hash: hash_str(name), name: name.into() }
    }
}

impl std::hash::Hash for NameKey {
    #[inline]
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        state.write_u64(self.hash);
    }
}

impl PartialEq for NameKey {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}
impl Eq for NameKey {}

impl hashbrown::Equivalent<NameKey> for StrKey<'_> {
    #[inline]
    fn equivalent(&self, key: &NameKey) -> bool {
        // Member names are a few bytes; comparing them inline beats a call to memcmp.
        self.hash == key.hash
            && self.s.len() == key.name.len()
            && self.s.bytes().zip(key.name.bytes()).all(|(a, b)| a == b)
    }
}

/// Everything registered under one member name: `ud.name` resolves with a single
/// lookup whether it is a method, a getter, or both (the method wins).
struct Member<'gc, T> {
    method: Option<Value<'gc>>,
    getter: Option<Box<UserDataGetterFn<'gc, T>>>,
    setter: Option<Box<UserDataSetterFn<'gc, T>>>,
}

impl<'gc, T> Default for Member<'gc, T> {
    fn default() -> Self {
        Member { method: None, getter: None, setter: None }
    }
}

/// Stores methods and fields for a specific UserData type T
pub struct UserDataTypedMap<'gc, T: UserData + 'gc> {
    /// Methods as registered, already in the native-call ABI (one dynamic call per
    /// invocation); `create_method_function` turns them into callable values once
    /// the registry has a `Mutation` to allocate with.
    methods: FxMap<Box<str>, NativeMethod<'gc>>,
    /// `ud.name`, `ud.name = v` and `ud:name()` all resolve here. A method is one
    /// `Value::NativeFunction` allocated once at registration (the old getter built a
    /// fresh `Gc<WrappedFn>` on every lookup, i.e. a GC allocation per method call).
    members: hashbrown::HashMap<NameKey, Member<'gc, T>, FxBuild>,
    // Keyed by `MetaMethod::as_ind()`; a Vec was indexed sparsely (e.g. index 25)
    // which panicked on insert into an empty Vec.
    meta_methods: HashMap<usize, UserDataMethodClosure<'gc>>,
    _phantom: PhantomData<T>,
}

impl<'gc, T: UserData + 'static> UserDataTypedMap<'gc, T> {
    pub fn new() -> Self {
        Self {
            methods: FxMap::default(),
            members: hashbrown::HashMap::default(),
            meta_methods: HashMap::new(),
            _phantom: PhantomData,
        }
    }

    pub fn to_string(&self) -> String {
        self.members
            .iter()
            .filter(|(_, m)| m.getter.is_some())
            .map(|(k, _)| &*k.name)
            .collect::<Vec<&str>>()
            .join(",")
    }

    // Create a NativeFunction that calls a UserData method
    // pub fn create_method_function<'a>(&mut self, mc: &Mutation<'gc>) {
    //     if let Some(&method_fn) = self.methods.get("t") {
    //         let native_fn = move |vm: &mut VM<'gc>,
    //                               mc: &Mutation<'gc>,
    //                               args: Vec<Value<'gc>>|
    //               -> InnerResult<'gc> {
    //             let method_args = args[1..].to_vec();
    //             if let Value::UserData(ud_ref) = args[0] {
    //                 let ud_borrow = ud_ref.borrow();
    //                 if let Ok(mut data_lock) = ud_borrow.data.lock() {
    //                     if let Some(typed_data) = data_lock.downcast_mut::<T>() {
    //                         return method_fn(vm, mc, typed_data, method_args);
    //                     }
    //                 };
    //             }
    //             Err(SiltError::UDBadCast)
    //         };
    //         let r = Rc::new(native_fn);
    //         self.method_cache.push(r.clone());
    //         elf.getters.insert(
    //             st.to_string(),
    //             Box::new(move |_, m, _| {
    //                 Ok(Value::NativeFunction(Gc::new(m, WrappedFn::new(r.clone()))))
    //             }),
    //         );
    //         // Some(Value::NativeFunction(Gc::new(mc, WrappedFn::new(r))))
    //     }
    // }

    // pub fn get_static_item(&self) -> NativeFunctionRef<'gc> {
    //     // let n = Box::new(42);
    //     let b=self.method_cache.last().unwrap();
    //     let rr=Box::leak(b);
    // }

    /// Turn each registered method into a callable `Value`, allocated once here.
    pub fn create_method_function(&mut self, mc: &Mutation<'gc>) {
        for (name, native_fn) in std::mem::take(&mut self.methods) {
            let raw = NativeFunctionRaw { func: native_fn };
            let value = Value::NativeFunction(Gc::new(mc, WrappedFn::new(Rc::new(raw))));
            self.member(&name).method = Some(value);
        }
    }
}

impl<'gc, T: UserData + 'static> UserDataTypedMap<'gc, T> {
    fn member(&mut self, name: &str) -> &mut Member<'gc, T> {
        self.members.entry(NameKey::new(name)).or_default()
    }
}

impl<'gc, T: UserData + 'static> Default for UserDataTypedMap<'gc, T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<'gc, T: UserData + 'static> UserDataMapTraitObj<'gc> for UserDataTypedMap<'gc, T> {
    // fn call_method(
    //     &self,
    //     vm: &VM<'gc>,
    //     mc: &Mutation<'gc>,
    //     ud: &mut UserDataWrapper,
    //     name: &str,
    //     args: Vec<Value<'gc>>,
    // ) -> InnerResult<'gc> {
    //     // TODO use old commit change b0f21fa5
    //     // if let Some(method_fn) = self.methods.get(name) {
    //     //     // Create a mutable VM reference for the method call
    //     //     let vm_mut = unsafe { &mut *(vm as *const VM<'gc> as *mut VM<'gc>) };
    //     //     return method_fn(vm_mut, mc, &args);
    //     // }
    //     Err(SiltError::UDNoMethodRef)
    // }

    fn call_meta_method(
        &self,
        _vm: &VM<'gc>,
        _mc: &Mutation<'gc>,
        _ud: &mut UserDataWrapper,
        _index: usize,
        _args: Vec<Value<'gc>>,
    ) -> InnerResult<'gc> {
        // TODO man this is broken, we can downcast but it wont work with our normal method
        // closure, we need a new thing??
        // if let Some(&method_fn) = self.meta_methods.get(index) {
        //     if let Ok(mut d) = ud.data.lock() {
        //
        //         return match d.downcast_mut() {
        //             Some(typed_ud) => method_fn(vm, mc, typed_ud, args),
        //             None => Err(SiltError::UDBadCast),
        //         };
        //     }
        // }
        Err(SiltError::UDNoMethodRef)
    }

    fn get_meta_method(&self, index: usize) -> Option<UserDataMethodClosure<'gc>> {
        self.meta_methods.get(&index).cloned()
    }

    fn trace(&self, cc: &gc_arena::Collection) {
        for m in self.members.values() {
            if let Some(v) = &m.method {
                v.trace(cc);
            }
        }
    }

    fn get_field(
        &self,
        vm: &VM<'gc>,
        mc: &Mutation<'gc>,
        ud: &UserDataWrapper,
        name: &str,
    ) -> InnerResult<'gc> {
        self.get_field_key(vm, mc, ud, StrKey::new(name))
    }

    #[inline]
    fn get_field_key(
        &self,
        vm: &VM<'gc>,
        mc: &Mutation<'gc>,
        ud: &UserDataWrapper,
        key: StrKey<'_>,
    ) -> InnerResult<'gc> {
        if let Some(member) = self.members.get(&key) {
            // Methods shadow same-named getters (they used to be inserted into the
            // getter map after the fields, overwriting).
            if let Some(m) = member.method {
                return Ok(m);
            }
            if let Some(getter_fn) = &member.getter {
                if let Ok(d) = ud.data.lock() {
                    return match ud.typed_ref::<T>(&*d) {
                        Some(typed_ud) => getter_fn(vm, mc, typed_ud),
                        None => Err(SiltError::UDBadCall),
                    };
                }
            }
        }
        Err(SiltError::UDNoFieldGet)
    }

    #[inline]
    fn set_field_key(
        &self,
        vm: &VM<'gc>,
        mc: &Mutation<'gc>,
        ud: &UserDataWrapper,
        key: StrKey<'_>,
        value: Value<'gc>,
    ) -> InnerResult<'gc> {
        if let Some(setter_fn) = self.members.get(&key).and_then(|m| m.setter.as_ref()) {
            if let Ok(mut d) = ud.data.lock() {
                return match ud.typed_mut::<T>(&mut *d) {
                    Some(typed_ud) => setter_fn(vm, mc, typed_ud, value),
                    None => Err(SiltError::UDBadCall),
                };
            }
        }
        Err(SiltError::UDNoFieldSet)
    }

    fn set_field(
        &self,
        vm: &VM<'gc>,
        mc: &Mutation<'gc>,
        ud: &mut UserDataWrapper,
        name: &str,
        value: Value<'gc>,
    ) -> InnerResult<'gc> {
        self.set_field_key(vm, mc, ud, StrKey::new(name), value)
    }
}

/// Type-erased container for UserData methods
pub struct UserDataMap<'gc> {
    type_name: &'static str,
    type_id: TypeId,
    data: Box<dyn UserDataMapTraitObj<'gc> + 'gc>,
}

impl<'gc> UserDataMap<'gc> {
    pub fn new<T: UserData + 'static>(methods: UserDataTypedMap<'gc, T>) -> Self {
        Self {
            type_name: T::type_name(),
            type_id: TypeId::of::<T>(),
            data: Box::new(methods),
        }
    }

    pub fn type_name(&self) -> &'static str {
        self.type_name
    }

    // pub fn call_method(
    //     &self,
    //     vm: &VM<'gc>,
    //     mc: &Mutation<'gc>,
    //     ud: &mut UserDataWrapper,
    //     name: &str,
    //     args: Vec<Value<'gc>>,
    // ) -> InnerResult<'gc> {
    //     self.data.call_method(vm, mc, ud, name, args)
    // }

    pub fn call_meta_method(
        &self,
        vm: &VM<'gc>,
        mc: &Mutation<'gc>,
        ud: &mut UserDataWrapper,
        index: usize,
        args: Vec<Value<'gc>>,
    ) -> InnerResult<'gc> {
        self.data.call_meta_method(vm, mc, ud, index, args)
    }

    /// Clone out the metamethod closure at `index` (cheap `Rc` clone). See the trait
    /// method — lets the VM release its registry borrow before calling with `&mut VM`.
    pub fn get_meta_method(&self, index: usize) -> Option<UserDataMethodClosure<'gc>> {
        self.data.get_meta_method(index)
    }

    pub fn get_field(
        &self,
        vm: &VM<'gc>,
        mc: &Mutation<'gc>,
        ud: &UserDataWrapper,
        name: &str,
    ) -> InnerResult<'gc> {
        self.data.get_field(vm, mc, ud, name)
    }

    pub fn set_field(
        &self,
        vm: &VM<'gc>,
        mc: &Mutation<'gc>,
        ud: &mut UserDataWrapper,
        name: &str,
        value: Value<'gc>,
    ) -> InnerResult<'gc> {
        self.data.set_field(vm, mc, ud, name, value)
    }

    /// [`get_field`](Self::get_field) by a name whose hash is already known.
    #[inline]
    pub fn get_field_key(
        &self,
        vm: &VM<'gc>,
        mc: &Mutation<'gc>,
        ud: &UserDataWrapper,
        key: StrKey<'_>,
    ) -> InnerResult<'gc> {
        self.data.get_field_key(vm, mc, ud, key)
    }

    /// [`set_field`](Self::set_field) by a name whose hash is already known.
    #[inline]
    pub fn set_field_key(
        &self,
        vm: &VM<'gc>,
        mc: &Mutation<'gc>,
        ud: &UserDataWrapper,
        key: StrKey<'_>,
        value: Value<'gc>,
    ) -> InnerResult<'gc> {
        self.data.set_field_key(vm, mc, ud, key, value)
    }
}

// /// Implementation of UserDataMethods for registering methods
// pub struct UserDataMethodsImpl<'a, 'gc, T: UserData + 'static> {
//     methods: &'a mut UserDataMethods<'gc, T>,
// }
//
// impl<'a, 'gc, T: UserData + 'static> UserDataMethodsImpl<'a, 'gc, T> {
//     pub fn new(methods: &'a mut UserDataMethods<'gc, T>) -> Self {
//         Self { methods }
//     }
// }
//

// fn userdata_trap<'a>(vm: &mut VM<'a>, mc: &Mutation<'a>, args: Vec<Value<'a>>) -> Value<'a> {
//     if let Some(Value::UserData(ud)) = args.get(0) {
//         let mut mu = (*ud).borrow_mut(mc);
//         let rud = mu.deref_mut();
//         let type_name = rud.type_name();
//         if let Some(map) = vm.userdata_registry.get_map(type_name) {
//             return map.call_method(vm, mc, rud, method_name, args);
//         }
//     }
//     Value::Nil
// }
//

// trait MyFromLuaMulti<'gc>{
//     type Type<'e>: FromLuaMulti<'gc,'e>;
// }
//
// struct MyHeldValue<'e>(&'e str);
// impl<'gc> MyFromLuaMulti<'gc> for MyHeldValue<'static>{
//     type Type<'e> = MyHeldValue<'e>;
// }

// <V as MyFromLuaMulti<'gc>>::Type<'e>

// type Boo<'gc, T,V,R> = for<'f> fn(
//             &mut VM<'gc>,
//             &Mutation<'gc>,
//             &mut T,
// // <V as FromLuaMulti<'f, 'gc> >::Output
//             V,
//             // <V as FromLuaMulti<'f, 'gc>>::Item,
//         ) -> R where R: ToLua<'gc>;

impl<'gc, T: UserData + 'static> UserDataMethods<'gc, T> for UserDataTypedMap<'gc, T> {
    fn add_meta_method<M, A, R, F>(&mut self, name: M, closure: F)
    where
        M: Into<MetaMethod>,
        A: FromLuaMulti<'gc>,
        R: ToLua<'gc>,
        F: MethodHandler<'gc, T, A, R> + 'gc,
    {
        let metamethod: MetaMethod = name.into();
        self.meta_methods.insert(
            metamethod.as_ind(),
            Rc::new(move |vm, mc, args| {
                let res = if let Some(ud_val) = args.first() {
                    match ud_val.apply_userdata_mut::<T, _, R>(mc, |ud| {
                        let method_args = &args[1..];
                        closure.call_method(vm, mc, Some(ud), method_args)
                    }) {
                        Ok(rr) => rr,
                        Err(SiltError::UDBadCall) => closure.call_method(vm, mc, None, args)?,
                        Err(e) => return Err(e),
                    }
                } else {
                    //first value not userdata, should fail? or only if REQUIRED? TODO
                    closure.call_method(vm, mc, None, args)?
                };
                R::to_lua(res, vm, mc)
            }),
        );
    }

    fn add_method_mut<A, R, F>(&mut self, name: &str, closure: F)
    where
        A: FromLuaMulti<'gc>,
        R: ToLua<'gc>,
        // for<'a> F: Fn(
        //         &mut VM<'gc>,
        //         &Mutation<'gc>,
        //         &mut T,
        //         <A as FromLuaMultiBorrow<'gc>>::Output<'a>,
        //     ) -> Result<R, SiltError>
        //     + 'gc,
        F: MethodHandler<'gc, T, A, R> + 'gc,
    {
        self.methods.insert(
            name.into(),
            Box::new(move |vm, mc, args| {
                let res = if let Some(ud_val) = args.first() {
                    match ud_val.apply_userdata_mut::<T, _, R>(mc, |ud| {
                        let method_args = &args[1..];
                        closure.call_method(vm, mc, Some(ud), method_args)
                    }) {
                        Ok(rr) => rr,
                        Err(SiltError::UDBadCall) => closure.call_method(vm, mc, None, args)?,
                        Err(e) => return Err(e),
                    }
                } else {
                    //first value not userdata, should fail? or only if REQUIRED? TODO
                    closure.call_method(vm, mc, None, args)?
                };
                Ok(NativeReturn::Single(R::to_lua(res, vm, mc)?))
            }),
        );
        //     if let Some(Value::UserData(ud_ref)) = args.get(0) {
        //         ud_ref.borrow_mut(mc).downcast_mut(apply)
        //         let mut ud_borrow = ud_ref.borrow_mut(mc).downcast_mut(apply);
        //         if let Ok(mut data_lock) = ud_borrow.
        //             if let Some(typed_data) = data_lock.downcast_mut::<T>() {
        //                 // Convert remaining arguments using FromLuaMulti
        //                 let method_args = &args[1..];
        //                 let converted_args = A::from_lua_multi(method_args, vm, mc)?;
        //                 let result = closure(vm, mc, typed_data, converted_args)?;
        //                 return R::to_lua(result, vm, mc);
        //             }
        //         }
        //     }
        //     Err(SiltError::UDBadCast)
        // }),
    }

    fn add_method<A, R, F>(&mut self, name: &str, closure: F)
    where
        A: FromLuaMulti<'gc>,
        R: ToLua<'gc>,
        // F: Fn(
        //         &VM<'gc>,
        //         &Mutation<'gc>,
        //         Option<&T>,
        //         <A as FromLuaMultiBorrow<'gc>>::Output,
        //     ) -> Result<R, SiltError>
        //     + 'gc,
        F: MethodHandler<'gc, T, A, R> + 'gc,
    {
        self.methods.insert(
            name.into(),
            Box::new(move |vm, mc, args| {
                let res = if let Some(ud_val) = args.first() {
                    match ud_val.apply_userdata_mut::<T, _, R>(mc, |ud| {
                        let method_args = &args[1..];
                        closure.call_method(vm, mc, Some(ud), method_args)
                    }) {
                        Ok(rr) => rr,
                        Err(SiltError::UDBadCall) => closure.call_method(vm, mc, None, args)?,
                        Err(e) => return Err(e),
                    }
                } else {
                    //first value not userdata, should fail? or only if REQUIRED? TODO
                    closure.call_method(vm, mc, None, args)?
                };
                Ok(NativeReturn::Single(R::to_lua(res, vm, mc)?))
            }),
        );
    }
}

impl<'gc, T: UserData + 'static> UserDataFields<'gc, T> for UserDataTypedMap<'gc, T> {
    fn add_field_method_get<F, R>(&mut self, name: &str, closure: F)
    where
        R: ToLua<'gc>,
        F: Fn(&VM<'gc>, &Mutation<'gc>, &T) -> ToInnerResult<'gc, R> + 'gc,
    {
        // println!("add getter {}", name);
        let func: Box<UserDataGetterFn<T>> =
            Box::new(move |vm, mc, ud| R::to_lua(closure(vm, mc, ud), vm, mc));
        self.member(name).getter = Some(func);
    }

    fn add_field_method_set<F, V, R>(&mut self, name: &str, closure: F)
    where
        V: FromLua<'gc>,
        R: ToLua<'gc>,
        F: Fn(&VM<'gc>, &Mutation<'gc>, &mut T, V) -> ToInnerResult<'gc, R> + 'gc,
    {
        // println!("add setter {}", name);
        let func: Box<UserDataSetterFn<T>> = Box::new(move |vm, mc, ud, arg| {
            R::to_lua(closure(vm, mc, ud, V::from_lua(&arg, vm, mc)?), vm, mc)
        });
        self.member(name).setter = Some(func);
    }
}

/// Registry for UserData types.
///
/// Keyed by the Rust `TypeId`, not `type_name()`: two types that report the same
/// name no longer silently share (and break) one map, and the per-access lookup
/// is a pass-through hash of the id instead of SipHash over a string. Maps live
/// in a dense `Vec` indexed by registration order.
pub struct UserDataRegistry<'gc> {
    by_type: TypeIdMap<usize>,
    maps: Vec<UserDataMap<'gc>>,
    instance_data: HashMap<usize, &'static str>, // Maps instance ID to type_name
}

impl<'gc> UserDataRegistry<'gc> {
    pub fn new() -> Self {
        Self {
            by_type: TypeIdMap::default(),
            maps: Vec::new(),
            instance_data: HashMap::new(),
        }
    }

    /// Register a UserData type (no-op if already registered)
    pub fn register<T: UserData>(&mut self, mc: &Mutation<'gc>) {
        let type_id = TypeId::of::<T>();
        if self.by_type.contains_key(&type_id) {
            return;
        }
        let mut typed_map = UserDataTypedMap::<T>::new();
        T::add_methods(&mut typed_map);
        T::add_fields(&mut typed_map);
        typed_map.create_method_function(mc);
        self.by_type.insert(type_id, self.maps.len());
        self.maps.push(UserDataMap::new(typed_map));
    }

    pub fn is_registered<T: UserData>(&self) -> bool {
        self.by_type.contains_key(&TypeId::of::<T>())
    }

    /// Register a UserData instance
    pub fn register_instance(&mut self, wrapper: &UserDataWrapper) {
        self.instance_data.insert(wrapper.id(), wrapper.type_name());
    }

    /// Methods/fields for the type a wrapper holds. The hot path: one
    /// pass-through hash and a `Vec` index.
    #[inline]
    pub fn get_map_for(&self, ud: &UserDataWrapper) -> Option<&UserDataMap<'gc>> {
        // A userdata remembers its type's slot in the registry that created it; the
        // type check covers one made elsewhere (`UserDataWrapper::new`, another VM).
        match self.maps.get(ud.map_slot as usize) {
            Some(m) if m.type_id == ud.type_id => Some(m),
            _ => self.by_type.get(&ud.type_id).map(|&i| &self.maps[i]),
        }
    }

    /// The slot of `T`'s map, registering the type first if needed.
    fn slot<T: UserData>(&mut self, mc: &Mutation<'gc>) -> u32 {
        if let Some(&i) = self.by_type.get(&TypeId::of::<T>()) {
            return i as u32;
        }
        self.register::<T>(mc);
        (self.maps.len() - 1) as u32
    }

    /// Methods/fields by `type_name()`. Linear over registered types; kept for
    /// callers that only have a name.
    pub fn get_map(&self, type_name: &str) -> Option<&UserDataMap<'gc>> {
        self.maps.iter().find(|m| m.type_name == type_name)
    }

    /// Get type name for a UserData instance
    pub fn get_type_for_instance(&self, id: usize) -> Option<&'static str> {
        self.instance_data.get(&id).copied()
    }
}

// The maps hold `Rc<dyn Fn + 'gc>` closures (not traceable) and, since
// `create_method_function`, one `Gc<WrappedFn>` per method — those are what
// `trace` marks. Closures capturing other `Gc`s is still the host's problem.
unsafe impl<'gc> Collect for UserDataRegistry<'gc> {
    fn trace(&self, cc: &gc_arena::Collection) {
        for m in &self.maps {
            m.data.trace(cc);
        }
    }
}

/// A wrapper for UserData objects. Holds no `Gc` pointers, so nothing to trace.
#[derive(Collect)]
#[collect(require_static)]
pub struct UserDataWrapper {
    data: Arc<Mutex<dyn Any + Send>>,
    id: usize,
    type_id: TypeId,
    type_name: &'static str,
    // Index in the VM's userdata_stack
    stack_index: Option<usize>,
    /// Index of this type's map in the creating VM's registry (`NO_SLOT` if unknown).
    map_slot: u32,
}

/// `map_slot` of a wrapper that was not created through a registry.
const NO_SLOT: u32 = u32::MAX;

pub struct WeakWrapper {
    data: Weak<Mutex<dyn Any + Send>>,
    id: usize,
    type_id: TypeId,
    type_name: &'static str,
    // Index in the VM's userdata_stack
    stack_index: Option<usize>,
    /// Index of this type's map in the creating VM's registry (`NO_SLOT` if unknown).
    map_slot: u32,
}

impl WeakWrapper {
    /// Create a new WeakWrapper from a UserDataWrapper
    pub fn from_wrapper(wrapper: &UserDataWrapper) -> Self {
        Self {
            data: Arc::downgrade(&wrapper.data),
            id: wrapper.id,
            type_id: wrapper.type_id,
            type_name: wrapper.type_name,
            stack_index: wrapper.stack_index,
            map_slot: wrapper.map_slot,
        }
    }

    /// Get the unique ID of the wrapped UserData
    pub fn id(&self) -> usize {
        self.id
    }

    /// Get the type name of the wrapped UserData
    pub fn type_name(&self) -> &'static str {
        self.type_name
    }

    /// Try to upgrade to a full UserDataWrapper
    pub fn upgrade(&self) -> Option<UserDataWrapper> {
        self.data.upgrade().map(|data| UserDataWrapper {
            data,
            id: self.id,
            type_id: self.type_id,
            type_name: self.type_name,
            stack_index: self.stack_index,
            map_slot: self.map_slot,
        })
    }

    /// Whether the wrapped value is a `T`, without locking.
    pub fn is_type<T: UserData>(&self) -> bool {
        self.type_id == TypeId::of::<T>()
    }

    /// Check if the original UserDataWrapper has been dropped
    pub fn is_dropped(&self) -> bool {
        self.data.strong_count() == 0
    }

    pub fn downcast_ref<'a, 'b: 'a, T: UserData, F, R>(&'a self, apply: F) -> Result<R, SiltError>
    where
        F: FnOnce(&T) -> Result<R, SiltError>,
    {
        let arc = match self.data.upgrade() {
            Some(arc) => arc,
            None => {
                return Err(SiltError::UDRefDropped);
            }
        };
        let i = arc.lock().map_err(|_| SiltError::UDNoMap)?;
        let ud = (*i).downcast_ref::<T>().ok_or(SiltError::UDBadCall)?;
        apply(ud)
    }

    pub fn downcast_mut<'a, 'b: 'a, T: UserData, F, R>(
        &'a mut self,
        apply: F,
    ) -> Result<R, SiltError>
    where
        F: FnOnce(&mut T) -> Result<R, SiltError>,
        R: ToLua<'b>,
    {
        let arc = match self.data.upgrade() {
            Some(arc) => arc,
            None => {
                return Err(SiltError::UDRefDropped);
            }
        };
        let mut i = arc.lock().map_err(|_| SiltError::UDNoMap)?;
        let ud = (*i).downcast_mut::<T>().ok_or(SiltError::UDBadCall)?;
        apply(ud)
    }

    /// Convert to a string representation
    pub fn to_string(&self) -> String {
        format!("{} weak userdata (id: {})", self.type_name, self.id)
    }
}

impl UserDataWrapper {
    /// Create a new UserData wrapper
    pub fn new<T: UserData>(data: T) -> Self {
        let type_name = T::type_name();
        let id = data.get_id();
        Self {
            data: Arc::new(Mutex::new(data)),
            id,
            type_id: TypeId::of::<T>(),
            type_name,
            stack_index: None,
            map_slot: NO_SLOT,
        }
    }

    /// The data as a `T`, given the locked payload. `type_id` is fixed at
    /// construction to the type the data was built from, so comparing it replaces
    /// `Any::downcast_ref`'s call through the vtable.
    #[inline]
    fn typed_ref<'a, T: UserData>(&self, data: &'a (dyn Any + Send)) -> Option<&'a T> {
        if self.type_id == TypeId::of::<T>() {
            // SAFETY: `data` is this wrapper's payload and `type_id` names its type.
            Some(unsafe { &*(data as *const (dyn Any + Send) as *const T) })
        } else {
            None
        }
    }

    #[inline]
    fn typed_mut<'a, T: UserData>(&self, data: &'a mut (dyn Any + Send)) -> Option<&'a mut T> {
        if self.type_id == TypeId::of::<T>() {
            // SAFETY: as in `typed_ref`.
            Some(unsafe { &mut *(data as *mut (dyn Any + Send) as *mut T) })
        } else {
            None
        }
    }

    /// Get the unique ID of the wrapped UserData
    pub fn id(&self) -> usize {
        self.id
    }

    /// Get the type name of the wrapped UserData
    pub fn type_name(&self) -> &'static str {
        self.type_name
    }

    /// Rust `TypeId` of the wrapped value
    pub fn type_id(&self) -> TypeId {
        self.type_id
    }

    // Get a reference to the wrapped data as Any
    // pub fn as_any(&self) -> &dyn Any {
    //     self.data.as_ref()
    // }

    // Get a mutable reference to the wrapped data as Any
    // pub fn as_any_mut<'a: 'static>(&mut self) -> &'a mut dyn Any {
    //     &mut self.data.borrow_mut()
    // }

    /// Set the stack index for this UserData
    pub fn set_stack_index(&mut self, index: usize) {
        self.stack_index = Some(index);
    }

    /// Get the stack index for this UserData
    pub fn stack_index(&self) -> Option<usize> {
        self.stack_index
    }

    /// Convert to a string representation
    pub fn to_string(&self) -> String {
        format!("{} userdata (id: {})", self.type_name, self.id)
    }

    fn to_silt<T>(e: Result<T, impl Error>, res: SiltError) -> Result<T, SiltError> {
        match e {
            Ok(t) => Ok(t),
            Err(_) => Err(res),
        }
    }

    /// Whether the wrapped value is a `T`. Compares the stored `TypeId`; no lock.
    pub fn is_type<T: UserData>(&self) -> bool {
        self.type_id == TypeId::of::<T>()
    }

    // pub fn lock()

    // pub fn downcast_mut2<'a, 'b: 'a, T:'static>(&'b mut self) -> Result<&'a mut T, SiltError> {
    //     let mut i = Self::to_silt(self.data.lock(),SiltError::UDNoMap)?;
    //     (*i).downcast_mut::<T>().ok_or(SiltError::Unknown)
    //     // self.data.lock().unwrap().downcast_mut::<T>().unwrap()
    //     //.downcast_mut::<T>()
    // }
    // pub fn
    // No `R: ToLua` bound — the body just returns the closure's result; the
    // bound was spurious and blocked generic wrappers (e.g. petrichor's EntRef).
    pub fn downcast_mut<'a, T: UserData, F, R>(&'a mut self, apply: F) -> Result<R, SiltError>
    where
        F: FnOnce(&mut T) -> Result<R, SiltError>,
    {
        let mut i = Self::to_silt(self.data.lock(), SiltError::UDNoMap)?;
        let ud = self.typed_mut::<T>(&mut *i).ok_or(SiltError::UDBadCall)?;
        apply(ud)
    }

    pub fn downcast_ref<'a, 'b: 'a, T: UserData, F, R>(&'a self, apply: F) -> Result<R, SiltError>
    where
        F: FnOnce(&T) -> Result<R, SiltError>,
    {
        let i = Self::to_silt(self.data.lock(), SiltError::UDNoMap)?;
        let ud = self.typed_ref::<T>(&*i).ok_or(SiltError::UDBadCall)?;
        apply(ud)
    }

    pub fn downcast_get<'a, 'b: 'a, T: UserData, F, R>(&'a self, apply: F) -> Result<R, SiltError>
    where
        F: FnOnce(&T) -> Result<R, SiltError>,
    {
        let i = Self::to_silt(self.data.lock(), SiltError::UDNoMap)?;
        let ud = self.typed_ref::<T>(&*i).ok_or(SiltError::UDBadCall)?;
        apply(ud)

        // Ok(Value::Nil)
        //.downcast_mut::<T>()
    }
}

// impl Deref for UserDataWrapper {
//     type Target = dyn Any;
//
//     fn deref(&self) -> &Self::Target {
//         self.data.borrow()
//     }
// }

// impl DerefMut for UserDataWrapper {
//     fn deref_mut(&mut self) -> &mut Self::Target {
//         let v=self.data.borrow_mut().lock().unwrap().downcast_mut().unwrap();
//     }
// }

impl Clone for UserDataWrapper {
    fn clone(&self) -> Self {
        // This is a shallow clone - we're just cloning the Box pointer, not the data inside
        Self {
            data: self.data.clone(),
            id: self.id,
            type_id: self.type_id,
            type_name: self.type_name,
            stack_index: self.stack_index,
            map_slot: self.map_slot,
        }
    }
}


/// Example UserData implementation
pub struct TestEnt {
    x: f64,
    y: f64,
    z: f64,
}

impl TestEnt {
    pub fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }
}

impl UserData for TestEnt {
    fn type_name() -> &'static str {
        "ent"
    }

    fn get_id(&self) -> usize {
        0
    }

    fn add_methods<'gc, M: UserDataMethods<'gc, Self>>(methods: &mut M) {
        methods.add_meta_method(
            MetaMethod::ToString,
            |_vm, mc, this: Option<&mut TestEnt>, _: ()| {
                let id = if let Some(ud) = this { ud.get_id() } else { 0 };
                Ok(Value::String(LuaStr::gc(mc, format!("[entity {}]", id))))
            },
        );

        methods.add_meta_method("__concat", |_vm, mc, this, _: ()| {
            let id = if let Some(ud) = this { ud.get_id() } else { 0 };
            Ok(Value::String(LuaStr::gc(mc, format!("[entity {}]", id))))
        });

        // Comparison metamethods (trivial impls — ignore the other operand — that just
        // prove `__eq`/`__lt`/`__le` dispatch through the comparison opcodes).
        methods.add_meta_method(MetaMethod::Eq, |_vm, _mc, _this, _: ()| Ok(Value::Bool(true)));
        methods.add_meta_method(MetaMethod::Lt, |_vm, _mc, _this, _: ()| Ok(Value::Bool(false)));
        methods.add_meta_method(MetaMethod::Le, |_vm, _mc, _this, _: ()| Ok(Value::Bool(true)));

        // `__pairs(ent)` returns a stateless iterator over the entity's x/y/z fields.
        // The iterator closure captures the field values and, given the previous key
        // (the generic-for "control"), yields the next `(key, value)` or nil. This is
        // the end-to-end proof that `pairs(userdata)` dispatches `__pairs` (§3 / §6.1).
        methods.add_meta_method(MetaMethod::Pairs, |_vm, mc, this, _: ()| {
            let (x, y, z) = this.map(|e| (e.x, e.y, e.z)).unwrap_or((0.0, 0.0, 0.0));
            let iter = move |_vm: &mut VM<'gc>, mc: &Mutation<'gc>, args: &[Value<'gc>]| {
                let control = args.get(1).cloned().unwrap_or(Value::Nil);
                let (k, v) = match &control {
                    Value::Nil => ("x", x),
                    Value::String(s) if s.as_str() == "x" => ("y", y),
                    Value::String(s) if s.as_str() == "y" => ("z", z),
                    _ => return Ok(vec![Value::Nil]),
                };
                Ok(vec![Value::String(LuaStr::gc(mc, k)), Value::Number(v)])
            };
            Ok(Value::NativeFunction(Gc::new(
                mc,
                WrappedFn::new(Rc::new(NativeFunctionRaw::new_multi(iter))),
            )))
        });

        // methods.add_method_mut::<VariadicMaker<Value<'gc>>, _, _>("pos", |_, _, this, arg: VariadicMaker<Value<'gc>>| {
        //     // Example of parsing a table to set position
        //     // if let Some(Value::Table(t)) = arg.first() {
        //     //     let tbl = t.borrow();
        //     //     if let Some(x) = tbl.get("x") {
        //     //         this.x = x.into();
        //     //     }
        //     //     if let Some(y) = tbl.get("y") {
        //     //         this.y = y.into();
        //     //     }
        //     //     if let Some(z) = tbl.get("z") {
        //     //         this.z = z.into();
        //     //     }
        //     // }
        //
        //     // if let Some(Value::Table(t)) = args.first() {
        //     //     let t_ref = (*t).borrow();
        //     //     if let Some(x) = t_ref.get("x") {
        //     //         this.x = x.into();
        //     //     }
        //     //     if let Some(y) = t_ref.get(Value::String("y".to_string())) {
        //     //         this.y = y.into();
        //     //     }
        //     //     if let Some(z) = t_ref.get(Value::String("z".to_string())) {
        //     //         this.z = z.into();
        //     //     }
        //     // }
        //     Ok(())
        // });

        // VariadicMaker<Value<'_>
        // || {
        //     r = convert
        //     out= c(r)
        //     convert_out(out)
        // }
        // Add a method that demonstrates multiple parameters
        // methods.add_method_mut::<'f, Variadic<'f,'gc,Value<'gc>>, _, std::result::Result<(), SiltError>>("set_pos", |vm, mc, this, args: Variadic<Value<'gc>>| {
        // let test: for<'f> fn(
        //     &'f mut VM<'gc>,
        //     &'f Mutation<'gc>,
        //     // &mut T,
        //     < V as FromLuaMulti<'f, 'gc>>::Output<'f> = |vm: &mut VM<'gc>, mc, args| Ok(()));

        methods.add_method_mut("test", |_vm, _mc, this, _test: f64| {
            // let v = args.deref();
            println!(
                "internal userdata method heehehehe (is self param userdata? {}!)",
                this.is_some()
            );
            let ve: Vec<i32> = vec![];
            Ok(ve)
        });

        methods.add_method_mut("iter", |_vm, _mc, _this, args: Variadic| {
            let ite = args.iter();
            println!("start iterate! we got:");
            ite.for_each(|v| {
                println!("value: {}", v);
            });
            Ok(())
        });

        // let closure = |vm, mc, this, args: (f64,)| Ok(());
        //
        //     let bx = Box::new(move |vm, mc, args: &[Value]| {
        //         if let Some(ud_val) = args.first() {
        //             let r = ud_val.apply_userdata::<TestEnt, _, Value>(mc, |ud| {
        //                 let method_args = &args[1..];
        //                 // let converted = A::from_lua_multi_borrow(method_args, vm, mc)?;
        //                 closure.call_method(vm, mc, ud, method_args)
        //             })?;
        //             // R::to_lua(r, vm, mc)
        //             Ok(Value::Nil)
        //         } else {
        //             //first value not userdata, should fail? or only if REQUIRED? TODO
        //             Err(SiltError::UDBadCast)
        //         }
        //     });
        //
        // let f: TestFn= TestFn{
        //     store: bx};

        // methods.add_method_mut("set_pos", |vm, mc, args: &Value<'gc>| {
        //     Ok(())
        //     // if args.len() >= 3 {
        //     //     if let Value::Number(x) = args[0] {
        //     //         this.x = x;
        //     //     } else if let Value::Integer(x) = args[0] {
        //     //         this.x = x as f64;
        //     //     }
        //     //
        //     //     if let Value::Number(y) = args[1] {
        //     //         this.y = y;
        //     //     } else if let Value::Integer(y) = args[1] {
        //     //         this.y = y as f64;
        //     //     }
        //     //
        //     //     if let Value::Number(z) = args[2] {
        //     //         this.z = z;
        //     //     } else if let Value::Integer(z) = args[2] {
        //     //         this.z = z as f64;
        //     //     }
        //     // }
        //     //
        //     // // Return multiple values as an example
        //     // let mut vals = vm.raw_table();
        //     // vals.push(Value::Number(this.x));
        //     // vals.push(Value::Number(this.y));
        //     // vals.push(Value::Number(this.z));
        //     //
        //     // Ok(vm.wrap_table(mc, vals))
        //     // Ok(Value::Nil)
        // });
    }

    fn add_fields<'gc, F: UserDataFields<'gc, Self>>(fields: &mut F) {
        fields.add_field_method_get("x", |_, _, this| Ok(Value::Number(this.x)));

        // fields.add_field_method_get("t", |vm,mc,this,_|{Ok(Value::Nil)});

        fields.add_field_method_set("x", |_, _, this, val| {
            if let Value::Number(x) = val {
                this.x = x;
            } else if let Value::Integer(x) = val {
                this.x = x as f64;
            }
        });

        fields.add_field_method_get("y", |_, _, this| Ok(Value::Number(this.y)));

        fields.add_field_method_set("y", |_, _, this, val| {
            if let Value::Number(y) = val {
                this.y = y;
            } else if let Value::Integer(y) = val {
                this.y = y as f64;
            }
            Ok(Value::Nil)
        });

        fields.add_field_method_get("z", |_, _, this| Ok(Value::Number(this.z)));

        fields.add_field_method_set("z", |_, _, this, val| {
            if let Value::Number(z) = val {
                this.z = z;
            } else if let Value::Integer(z) = val {
                this.z = z as f64;
            }
            Ok(Value::Nil)
        });
    }
}

/// Metamethods that can be implemented by UserData types
#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub enum MetaMethod {
    #[default]
    None,
    /// +
    Add,
    /// -
    Sub,
    /// *
    Mul,
    /// /
    Div,
    /// %
    Mod,
    /// ^
    Pow,
    /// - (unary minus)
    Unm,
    /// //
    IDiv,
    /// &
    BAnd,
    /// |
    BOr,
    /// ~
    BXor,
    /// ~
    BNot,
    /// <<
    Shl,
    /// >>
    Shr,
    /// ..
    Concat,
    /// #
    Len,
    /// ==
    Eq,
    /// <
    Lt,
    /// <=
    Le,
    /// >
    Gt,
    /// >=
    Ge,
    /// []
    Index,
    /// []= x
    NewIndex,
    Call,     // (...)
    ToString, // tostring etc
    Pairs,    // pairs builtin fn
    IPairs,   // ipairs builtin fn
}

impl std::fmt::Display for MetaMethod {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MetaMethod::None => write!(f, "!!"),
            MetaMethod::Add => write!(f, "+"),
            MetaMethod::Sub => write!(f, "-"),
            MetaMethod::Mul => write!(f, "*"),
            MetaMethod::Div => write!(f, "/"),
            MetaMethod::Mod => write!(f, "%"),
            MetaMethod::Pow => write!(f, "^"),
            MetaMethod::Unm => write!(f, "-"),
            MetaMethod::IDiv => write!(f, "//"),
            MetaMethod::BAnd => write!(f, "&"),
            MetaMethod::BOr => write!(f, "|"),
            MetaMethod::BXor => write!(f, "~"),
            MetaMethod::BNot => write!(f, "~"),
            MetaMethod::Shl => write!(f, "<<"),
            MetaMethod::Shr => write!(f, ">>"),
            MetaMethod::Concat => write!(f, ".."),
            MetaMethod::Len => write!(f, "#"),
            MetaMethod::Eq => write!(f, "=="),
            MetaMethod::Lt => write!(f, "<"),
            MetaMethod::Le => write!(f, "<="),
            MetaMethod::Gt => write!(f, ">"),
            MetaMethod::Ge => write!(f, ">="),
            MetaMethod::Index => write!(f, "[]"),
            MetaMethod::NewIndex => write!(f, "[]="),
            MetaMethod::Call => write!(f, "()"),
            MetaMethod::ToString => write!(f, "tostring"),
            MetaMethod::Pairs => write!(f, "pairs"),
            MetaMethod::IPairs => write!(f, "ipairs"),
        }
    }
}

impl<'a> Into<MetaMethod> for &'a str {
    fn into(self) -> MetaMethod {
        match self {
            "__add" => MetaMethod::Add,
            "__sub" => MetaMethod::Sub,
            "__mul" => MetaMethod::Mul,
            "__div" => MetaMethod::Div,
            "__mod" => MetaMethod::Mod,
            "__pow" => MetaMethod::Pow,
            "__unm" => MetaMethod::Unm,
            "__idiv" => MetaMethod::IDiv,
            "__band" => MetaMethod::BAnd,
            "__bor" => MetaMethod::BOr,
            "__bxor" => MetaMethod::BXor,
            "__bnot" => MetaMethod::BNot,
            "__shl" => MetaMethod::Shl,
            "__shr" => MetaMethod::Shr,
            "__concat" => MetaMethod::Concat,
            "__len" => MetaMethod::Len,
            "__eq" => MetaMethod::Eq,
            "__lt" => MetaMethod::Lt,
            "__le" => MetaMethod::Le,
            "__gt" => MetaMethod::Gt,
            "__ge" => MetaMethod::Ge,
            "__index" => MetaMethod::Index,
            "__newindex" => MetaMethod::NewIndex,
            "__call" => MetaMethod::Call,
            "__tostring" => MetaMethod::ToString,
            "__pairs" => MetaMethod::Pairs,
            "__ipairs" => MetaMethod::IPairs,
            _ => panic!("Unknown metamethod: {}", self),
        }
    }
}

impl From<OpCode> for MetaMethod {
    fn from(op: OpCode) -> Self {
        match op {
            OpCode::ADD => MetaMethod::Add,
            OpCode::SUB => MetaMethod::Sub,
            OpCode::MULTIPLY => MetaMethod::Mul,
            OpCode::DIVIDE => MetaMethod::Div,
            // OpCode::MODULO => MetaMethod::Mod,
            _ => unimplemented!(),
        }
    }
}

impl MetaMethod {
    pub fn as_table_key(&self) -> &'static str {
        match self {
            MetaMethod::None => "__",
            MetaMethod::Add => "__add",
            MetaMethod::Sub => "__sub",
            MetaMethod::Mul => "__mul",
            MetaMethod::Div => "__div",
            MetaMethod::Mod => "__mod",
            MetaMethod::Pow => "__pow",
            MetaMethod::Unm => "__unm",
            MetaMethod::IDiv => "__idiv",
            MetaMethod::BAnd => "__band",
            MetaMethod::BOr => "__bor",
            MetaMethod::BXor => "__bxor",
            MetaMethod::BNot => "__bnot",
            MetaMethod::Shl => "__shl",
            MetaMethod::Shr => "__shr",
            MetaMethod::Concat => "__concat",
            MetaMethod::Len => "__len",
            MetaMethod::Eq => "__eq",
            MetaMethod::Lt => "__lt",
            MetaMethod::Le => "__le",
            MetaMethod::Gt => "__gt",
            MetaMethod::Ge => "__ge",
            MetaMethod::Index => "__index",
            MetaMethod::NewIndex => "__newindex",
            MetaMethod::Call => "__call",
            MetaMethod::ToString => "__tostring",
            MetaMethod::Pairs => "__pairs",
            MetaMethod::IPairs => "__ipairs",
        }
    }
    fn as_ind(&self) -> usize {
        match self {
            MetaMethod::None => 0,
            MetaMethod::Add => 1,
            MetaMethod::Sub => 2,
            MetaMethod::Mul => 3,
            MetaMethod::Div => 4,
            MetaMethod::Mod => 5,
            MetaMethod::Pow => 6,
            MetaMethod::Unm => 7,
            MetaMethod::IDiv => 8,
            MetaMethod::BAnd => 9,
            MetaMethod::BOr => 10,
            MetaMethod::BXor => 11,
            MetaMethod::BNot => 12,
            MetaMethod::Shl => 13,
            MetaMethod::Shr => 14,
            MetaMethod::Concat => 15,
            MetaMethod::Len => 16,
            MetaMethod::Eq => 17,
            MetaMethod::Lt => 18,
            MetaMethod::Le => 19,
            MetaMethod::Gt => 20,
            MetaMethod::Ge => 21,
            MetaMethod::Index => 22,
            MetaMethod::NewIndex => 23,
            MetaMethod::Call => 24,
            MetaMethod::ToString => 25,
            MetaMethod::Pairs => 26,
            MetaMethod::IPairs => 27,
        }
    }
}

/// Helper functions for VM integration
pub mod vm_integration {
    use gc_arena::lock::RefLock;

    use super::*;
    use crate::lua::{UDVec, VM};

    /// Create a new UserData value while registering it's type and storing it on the UD stack
    pub fn create_userdata_raw<'gc, T: UserData>(
        reg: &mut UserDataRegistry<'gc>,
        mc: &Mutation<'gc>,
        data: T,
        userdata_stack: &mut Option<UDVec>,
    ) -> UserDataWrapper {
        let slot = reg.slot::<T>(mc);

        // Create the UserData wrapper
        let mut wrapper = UserDataWrapper::new(data);
        wrapper.map_slot = slot;

        // Add to the userdata_stack and get the index
        if let Some(stack) = userdata_stack {
            prune_before_push(&mut stack.0);
            let index = stack.0.len();
            wrapper.set_stack_index(index);

            // Create a weak wrapper and store it in the stack
            let weak_wrapper = WeakWrapper::from_wrapper(&wrapper);
            stack.0.push(weak_wrapper);
        };
        wrapper
    }

    /// Below this many entries the weak list is never pruned.
    const PRUNE_MIN: usize = 256;

    /// Keep the weak list from growing without bound when the host never calls
    /// `drain_userdata`: every creation appends a weak handle, and a dead handle still
    /// pins its userdata's allocation. When the list is full (the push would
    /// reallocate) the dead handles are dropped instead; if most were alive the list
    /// is given room to double, so a sweep over `n` entries happens at most once per
    /// `n / 2` creations (amortised O(1)), and a mostly-dead list gives memory back.
    fn prune_before_push(list: &mut Vec<WeakWrapper>) {
        if list.len() < PRUNE_MIN || list.len() < list.capacity() {
            return;
        }
        list.retain(|w| !w.is_dropped());
        let live = list.len();
        if live > list.capacity() / 2 {
            list.reserve(live.max(PRUNE_MIN));
        } else if live < list.capacity() / 4 {
            list.shrink_to((live * 2).max(PRUNE_MIN));
        }
    }

    /// Create UserData value and return both it and a weak wrapper, skip storing the wrapper
    pub fn create_userdata_tuple<'gc, T: UserData>(
        reg: &mut UserDataRegistry<'gc>,
        mc: &Mutation<'gc>,
        data: T,
    ) -> (UserDataWrapper, WeakWrapper) {
        let slot = reg.slot::<T>(mc);

        // Create the UserData wrapper
        let mut wrapper = UserDataWrapper::new(data);
        wrapper.map_slot = slot;

        // Create a weak wrapper and store it in the stack
        let weak_wrapper = WeakWrapper::from_wrapper(&wrapper);
        (wrapper, weak_wrapper)
    }

    /// Create a new UserData value
    pub fn create_userdata<'gc, T: UserData>(
        reg: &mut UserDataRegistry<'gc>,
        mc: &Mutation<'gc>,
        data: T,
        userdata_stack: &mut Option<UDVec>,
    ) -> Value<'gc> {
        let ud = create_userdata_raw(reg, mc, data, userdata_stack);

        let ud_gc = Gc::new(mc, RefLock::new(ud));

        // Set the stack index in the GC-managed wrapper
        // ud_gc.borrow_mut(mc).set_stack_index(index);

        // Return as a Value
        Value::UserData(ud_gc)
    }

    /// Call a method on a UserData value
    // pub fn call_method<'gc>(
    //     vm: &VM<'gc>,
    //     reg: &UserDataRegistry<'gc>,
    //     mc: &Mutation<'gc>,
    //     userdata: &mut UserDataWrapper,
    //     method_name: &str,
    //     args: Vec<Value<'gc>>,
    // ) -> Result<Value<'gc>, SiltError> {
    //     let type_name = userdata.type_name();
    //
    //     // Look up the method in the registry
    //     if let Some(map) = reg.get_map(type_name) {
    //         return map.call_method(vm, mc, userdata, method_name, args);
    //     }
    //
    //     Err(SiltError::UDNoMap)
    // }

    /// Call a metamethod on a UserData value. Resolves the closure from the registry,
    /// clones it out (cheap `Rc`) to release the borrow on `vm.userdata_registry`, then
    /// invokes it with `&mut VM`. `args[0]` must be the userdata Value itself — the
    /// stored closure re-borrows it internally via `apply_userdata_mut`, so we must NOT
    /// hold a borrow across the call. Errors with `MetaMethodMissing` if absent.
    pub fn call_meta_method<'gc>(
        vm: &mut VM<'gc>,
        mc: &Mutation<'gc>,
        ud_gc: Gc<'gc, RefLock<UserDataWrapper>>,
        meta_method: MetaMethod,
        args: &[Value<'gc>],
    ) -> Result<Value<'gc>, SiltError> {
        let key = meta_method.as_ind();
        let closure = vm
            .userdata_registry
            .get_map_for(&ud_gc.borrow())
            .and_then(|m| m.get_meta_method(key));
        match closure {
            Some(f) => f(vm, mc, args),
            None => Err(SiltError::MetaMethodMissing(meta_method)),
        }
    }

    /// Get a field from a UserData value
    pub fn get_field<'gc>(
        vm: &VM<'gc>,
        reg: &UserDataRegistry<'gc>,
        mc: &Mutation<'gc>,
        userdata: &mut UserDataWrapper,
        field_name: &str,
    ) -> Result<Value<'gc>, SiltError> {
        match reg.get_map_for(userdata) {
            Some(map) => map.get_field(vm, mc, userdata, field_name),
            None => Err(SiltError::UDNoMap),
        }
    }

    /// The lookup key for a field access: a string key brings its cached hash.
    #[inline]
    fn with_key<'gc, R>(key: &Value<'gc>, f: impl FnOnce(StrKey<'_>) -> R) -> R {
        match key {
            Value::String(s) => f(StrKey { s: s.as_str(), hash: s.key_hash() }),
            other => f(StrKey::new(&other.pure_string())),
        }
    }

    /// [`get_field`] as the VM uses it: keyed by the script value (no hashing of a
    /// string constant's name) and through a shared borrow of the wrapper.
    #[inline]
    pub fn get_field_key<'gc>(
        vm: &VM<'gc>,
        reg: &UserDataRegistry<'gc>,
        mc: &Mutation<'gc>,
        userdata: &UserDataWrapper,
        key: &Value<'gc>,
    ) -> Result<Value<'gc>, SiltError> {
        match reg.get_map_for(userdata) {
            Some(map) => with_key(key, |k| map.get_field_key(vm, mc, userdata, k)),
            None => Err(SiltError::UDNoMap),
        }
    }

    /// [`set_field`] as the VM uses it; see [`get_field_key`].
    #[inline]
    pub fn set_field_key<'gc>(
        vm: &VM<'gc>,
        reg: &UserDataRegistry<'gc>,
        mc: &Mutation<'gc>,
        userdata: &UserDataWrapper,
        key: &Value<'gc>,
        value: Value<'gc>,
    ) -> Result<Value<'gc>, SiltError> {
        match reg.get_map_for(userdata) {
            Some(map) => with_key(key, |k| map.set_field_key(vm, mc, userdata, k, value)),
            None => Err(SiltError::UDNoMap),
        }
    }

    /// Set a field on a UserData value
    pub fn set_field<'gc>(
        vm: &VM<'gc>,
        reg: &UserDataRegistry<'gc>,
        mc: &Mutation<'gc>,
        userdata: &mut UserDataWrapper,
        field_name: &str,
        value: Value<'gc>,
    ) -> Result<Value<'gc>, SiltError> {
        match reg.get_map_for(userdata) {
            Some(map) => map.set_field(vm, mc, userdata, field_name, value),
            None => Err(SiltError::UDNoMap),
        }
    }
}
