//! Method handles, and call sites that are linked at run time.

use std::sync::atomic::Ordering::*;

use bareapk_dex::Value as DexValue;

use crate::class::dexfile::DexFile;
use crate::class::resolve::Call;
use crate::class::{Class, Field, Method, at};
use crate::natives::reflect::widen;
use crate::object::{JavaType, Ref, Value, array_data};
use crate::{Env, Thrown};

/// The numbers of `MethodHandle.handleKind`.
mod kind {
    pub const VIRTUAL: i32 = 0;
    pub const SUPER: i32 = 1;
    pub const DIRECT: i32 = 2;
    pub const STATIC: i32 = 3;
    pub const INTERFACE: i32 = 4;
    pub const TRANSFORM: i32 = 5;
    pub const VAR_HANDLE: i32 = 6;
    pub const VAR_HANDLE_EXACT: i32 = 7;
    pub const GET: i32 = 8;
    pub const PUT: i32 = 9;
    pub const GET_STATIC: i32 = 10;
    pub const PUT_STATIC: i32 = 11;
}

/// Parameter types and result type of a call.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Shape {
    pub params: Vec<&'static Class>,
    pub result: &'static Class,
}

impl Shape {
    fn text(&self) -> String {
        let params: Vec<String> = self.params.iter().map(|p| p.name()).collect();
        format!("({}){}", params.join(", "), self.result.name())
    }
}

fn is_wide(class: &Class) -> bool {
    class.is_primitive() && matches!(class.letter, b'J' | b'D')
}

/// The letter of a type in raw values.
pub(super) fn letter(class: &Class) -> u8 {
    if class.is_primitive() { class.letter } else { b'L' }
}

/// One raw value for each parameter.
pub(super) fn split(params: &[&'static Class], words: &[u32]) -> Vec<u64> {
    let mut at = 0;
    let mut next = || {
        at += 1;
        words.get(at - 1).copied().unwrap_or(0)
    };
    params
        .iter()
        .map(|p| {
            let low = u64::from(next());
            if is_wide(p) { low | u64::from(next()) << 32 } else { low }
        })
        .collect()
}

fn join(params: &[&'static Class], values: &[u64]) -> Vec<u32> {
    let mut words = Vec::with_capacity(values.len() + 2);
    for (p, v) in params.iter().zip(values) {
        words.push(*v as u32);
        if is_wide(p) {
            words.push((*v >> 32) as u32);
        }
    }
    words
}

impl Env {
    pub(super) fn throw_wrong_type(&self, want: &str, found: &str) -> Thrown {
        self.throw("java/lang/invoke/WrongMethodTypeException", &format!("Expected {want} but was {found}"))
    }

    /// The types of a prototype in code of `from`.
    pub(super) fn shape_of_proto(&self, from: &'static Class, index: u32) -> Result<Shape, Thrown> {
        let file = from.file().expect("bytecode comes from a DEX file");
        let bad = |e: bareapk_dex::Error| self.throw("java/lang/VerifyError", &e.to_string());
        let proto = file.dex.proto(index).map_err(bad)?;
        let params = proto.params.iter().map(|t| self.resolve_type(from, t)).collect::<Result<_, _>>()?;
        Ok(Shape { params, result: self.resolve_type(from, proto.return_type)? })
    }

    pub(super) fn shape_of_type(&self, ty: Ref) -> Result<Shape, Thrown> {
        let known = self.vm().known();
        let params: Ref = self.load_at(ty, known.type_params, Relaxed);
        let result: Ref = self.load_at(ty, known.type_result, Relaxed);
        let params = self.elements::<Ref>(params)?.iter().map(|c| self.class_static(c)).collect();
        Ok(Shape { params, result: self.class_static(result) })
    }

    /// The `MethodType` for some types. Equal types give the same object.
    pub(crate) fn method_type(&self, shape: &Shape) -> Result<Ref, Thrown> {
        let list = self.ref_vec();
        shape.params.iter().for_each(|c| list.push(c.object()));
        let params = list.to_array(self.vm().known().class)?;
        self.call_static(
            "java/lang/invoke/MethodType",
            "methodType",
            "(Ljava/lang/Class;[Ljava/lang/Class;)Ljava/lang/invoke/MethodType;",
            (shape.result.object(), params),
        )
    }

    /// Converts a value from its type at a call to the wanted type, as `MethodHandle.asType` says.
    pub(super) fn adapt(&self, raw: u64, from: &'static Class, to: &'static Class) -> Result<u64, Thrown> {
        if from == to {
            return Ok(raw);
        }
        let wrong = || self.throw_wrong_type(&to.name(), &from.name());
        match (from.is_primitive(), to.is_primitive()) {
            (true, true) => {
                let value = Value::from_raw(from.letter, raw);
                if to.letter == b'V' {
                    return Ok(0);
                }
                widen(value, to.letter).map(Value::to_raw).ok_or_else(wrong)
            }
            (true, false) => {
                if from.letter == b'V' {
                    return Ok(0);
                }
                let boxed = self.box_value(Value::from_raw(from.letter, raw))?;
                if self.is_instance(boxed, to) { Ok(boxed.to_raw()) } else { Err(wrong()) }
            }
            (false, true) => {
                if to.letter == b'V' {
                    return Ok(0);
                }
                let object = Ref::from_raw(raw);
                if object.is_null() {
                    return Err(self.throw_null("null cannot be unboxed"));
                }
                match self.unbox(object).and_then(|v| widen(v, to.letter)) {
                    Some(v) => Ok(v.to_raw()),
                    None => {
                        let text =
                            format!("{} cannot be cast to {}", self.class_of(object).name(), to.name());
                        Err(self.throw("java/lang/ClassCastException", &text))
                    }
                }
            }
            (false, false) => {
                let object = Ref::from_raw(raw);
                if object.is_null() || self.class_of_static(object).is_subclass_of(to) {
                    return Ok(raw);
                }
                let text = format!("{} cannot be cast to {}", self.class_of(object).name(), to.name());
                Err(self.throw("java/lang/ClassCastException", &text))
            }
        }
    }

    pub(super) fn invoke_polymorphic(
        &self,
        from: &'static Class,
        method: u32,
        proto: u32,
        args: &[u32],
    ) -> Result<u64, Thrown> {
        let m = self.resolve_method(from, method, Call::Virtual)?;
        let known = self.vm().known();
        let receiver = Ref::from_offset(args.first().copied().unwrap_or(0));
        if receiver.is_null() {
            let text =
                format!("Attempt to invoke virtual method '{}' on a null object reference", m.full_name());
            return Err(self.throw_null(&text));
        }
        let shape = self.shape_of_proto(from, proto)?;
        let values = split(&shape.params, &args[1..]);
        if m.class() == known.var_handle {
            let mode = m.name();
            return self.use_var_handle(receiver, &mode, &shape, &values);
        }
        if m.class() != known.method_handle {
            let text = format!("{} is not signature polymorphic", m.full_name());
            return Err(self.throw("java/lang/IncompatibleClassChangeError", &text));
        }
        if m.name() == "invokeExact" {
            let ty: Ref = self.load_at(receiver, known.handle_type, Relaxed);
            let want = self.shape_of_type(ty)?;
            if want != shape {
                return Err(self.throw_wrong_type(&want.text(), &shape.text()));
            }
            return self.invoke_handle(receiver, &shape, &values);
        }
        self.invoke_handle_as(receiver, &shape, &values)
    }

    /// `MethodHandle.invoke`: converts between the types of the call and those of the handle.
    pub(crate) fn invoke_handle_as(&self, handle: Ref, shape: &Shape, values: &[u64]) -> Result<u64, Thrown> {
        let known = self.vm().known();
        let ty: Ref = self.load_at(handle, known.handle_type, Relaxed);
        if self.shape_of_type(ty)? == *shape {
            return self.invoke_handle(handle, shape, values);
        }
        let as_type = "(Ljava/lang/invoke/MethodType;)Ljava/lang/invoke/MethodHandle;";
        let adapted: Ref = self.call(handle, "asType", as_type, (self.method_type(shape)?,))?;
        self.invoke_handle(adapted, shape, values)
    }

    /// Runs a handle whose type is that of the call.
    pub(crate) fn invoke_handle(&self, handle: Ref, shape: &Shape, values: &[u64]) -> Result<u64, Thrown> {
        let known = self.vm().known();
        let member: i64 = self.load_at(handle, known.handle_member, Relaxed);
        // SAFETY: the kinds below decide which of the two the number names. The platform's code and this file make
        // handles only with the numbers of members that the runtime gave out.
        let method = || unsafe { &*self.at(member as u32).cast::<Method>() };
        let field = || self.field_of_number(member);
        let words = || join(&shape.params, values);
        let object = Ref::from_raw(values.first().copied().unwrap_or(0));
        let non_null = || {
            if object.is_null() {
                Err(self.throw_null("the receiver of a method handle is null"))
            } else {
                Ok(())
            }
        };
        match self.load_at::<i32>(handle, known.handle_kind, Relaxed) {
            kind::STATIC => {
                self.initialize(method().class_static())?;
                self.invoke_raw(method(), &words())
            }
            // These make their object themselves, so there is no receiver.
            kind::DIRECT if method().class().is_string() && method().is_constructor() => {
                self.invoke_raw(self.string_factory(method())?, &words())
            }
            kind::DIRECT => {
                non_null()?;
                self.invoke_raw(method(), &words())
            }
            kind::SUPER => {
                non_null()?;
                // The class that `super` belongs to is the type of the receiver.
                let found = self.select_super(shape.params[0], method())?;
                if found.is_abstract() {
                    let text = format!("cannot invoke the abstract method {}", found.full_name());
                    return Err(self.throw("java/lang/IllegalAccessException", &text));
                }
                self.invoke_raw(found, &words())
            }
            kind::VIRTUAL | kind::INTERFACE => {
                non_null()?;
                self.invoke_raw(self.class_of_static(object).select(method()), &words())
            }
            kind::GET => {
                non_null()?;
                let f = field();
                Ok(self.load_raw(object, f.offset, f.letter(), crate::api::order(f)))
            }
            kind::PUT => {
                non_null()?;
                let f = field();
                let value = Value::from_raw(f.letter(), values.get(1).copied().unwrap_or(0));
                self.store_value(object, f.offset, value, crate::api::store_order(f));
                Ok(0)
            }
            kind::GET_STATIC => {
                let f = field();
                self.initialize(f.class_static())?;
                Ok(self.load_raw(f.class().object(), f.offset, f.letter(), crate::api::order(f)))
            }
            kind::PUT_STATIC => {
                let f = field();
                self.initialize(f.class_static())?;
                let value = Value::from_raw(f.letter(), values.first().copied().unwrap_or(0));
                self.store_value(f.class().object(), f.offset, value, crate::api::store_order(f));
                Ok(0)
            }
            kind::VAR_HANDLE | kind::VAR_HANDLE_EXACT => {
                // The first argument is the variable handle, and the member is the method of `VarHandle`.
                non_null()?;
                let shape = Shape { params: shape.params[1..].to_vec(), result: shape.result };
                self.use_var_handle(object, &method().name(), &shape, &values[1..])
            }
            kind::TRANSFORM => self.transform(handle, shape, values),
            other => Err(self.throw("java/lang/InternalError", &format!("method handle of kind {other}"))),
        }
    }

    /// Handles that Java code implements get their arguments in an `EmulatedStackFrame`.
    fn transform(&self, handle: Ref, shape: &Shape, values: &[u64]) -> Result<u64, Thrown> {
        let ty = self.method_type(shape)?;
        let create = "(Ljava/lang/invoke/MethodType;)Ldalvik/system/EmulatedStackFrame;";
        let frame: Ref = self.call_static("dalvik/system/EmulatedStackFrame", "create", create, (ty,))?;
        let (references, bytes) =
            (self.field::<Ref>(frame, "references")?, self.field::<Ref>(frame, "stackFrame")?);
        let (mut r, mut b) = (0, 0);
        for (p, v) in shape.params.iter().zip(values) {
            self.put_in_frame(references, bytes, &mut r, &mut b, p, *v);
        }
        self.call::<()>(handle, "transform", "(Ldalvik/system/EmulatedStackFrame;)V", (frame,))?;
        Ok(self.get_from_frame(references, bytes, &mut r, &mut b, shape.result))
    }

    /// Primitive values are packed with four or eight bytes each. References have an array of their own.
    fn put_in_frame(&self, references: Ref, bytes: Ref, r: &mut u32, b: &mut u32, ty: &Class, raw: u64) {
        if !ty.is_primitive() {
            self.store_at(references, array_data(2) + *r * 4, Ref::from_raw(raw), Relaxed);
            *r += 1;
        } else if ty.letter != b'V' {
            self.store_at(bytes, array_data(0) + *b, raw as i32, Relaxed);
            *b += 4;
            if is_wide(ty) {
                self.store_at(bytes, array_data(0) + *b, (raw >> 32) as i32, Relaxed);
                *b += 4;
            }
        }
    }

    fn get_from_frame(&self, references: Ref, bytes: Ref, r: &mut u32, b: &mut u32, ty: &Class) -> u64 {
        if !ty.is_primitive() {
            *r += 1;
            return self.load_at::<Ref>(references, array_data(2) + (*r - 1) * 4, Relaxed).to_raw();
        }
        if ty.letter == b'V' {
            return 0;
        }
        let mut word = || {
            *b += 4;
            u64::from(self.load_at::<i32>(bytes, array_data(0) + *b - 4, Relaxed) as u32)
        };
        let low = word();
        if is_wide(ty) { low | word() << 32 } else { low }
    }

    /// `MethodHandle.invokeExactWithFrame`: the way from the frame of a transformer to the next handle.
    pub(crate) fn invoke_with_frame(&self, handle: Ref, frame: Ref) -> Result<(), Thrown> {
        let shape = self.shape_of_type(self.field::<Ref>(frame, "type")?)?;
        let (references, bytes) =
            (self.field::<Ref>(frame, "references")?, self.field::<Ref>(frame, "stackFrame")?);
        let (mut r, mut b) = (0, 0);
        let values: Vec<u64> =
            shape.params.iter().map(|p| self.get_from_frame(references, bytes, &mut r, &mut b, p)).collect();
        let result = self.invoke_handle_as(handle, &shape, &values)?;
        self.put_in_frame(references, bytes, &mut r, &mut b, shape.result, result);
        Ok(())
    }

    // --- Constants of code ---

    /// An object that belongs to a constant of a file, made once.
    fn constant(
        &self,
        file: &'static DexFile,
        table: u8,
        index: u32,
        make: impl FnOnce() -> Result<Ref, Thrown>,
    ) -> Result<Ref, Thrown> {
        let key = (std::ptr::from_ref(file) as usize, table, index);
        let all = &self.vm().dynamic;
        let known = all.lock().unwrap_or_else(|e| e.into_inner()).get(&key).map(|g| g.get(self));
        if let Some(r) = known {
            return Ok(r);
        }
        // Two threads can make it at the same time, and the first one stored is what both use.
        let made = self.global(make()?);
        Ok(all.lock().unwrap_or_else(|e| e.into_inner()).entry(key).or_insert(made).get(self))
    }

    pub(super) fn resolve_method_type(&self, from: &'static Class, index: u32) -> Result<Ref, Thrown> {
        let file = from.file().expect("bytecode comes from a DEX file");
        self.constant(file, 0, index, || self.method_type(&self.shape_of_proto(from, index)?))
    }

    pub(super) fn resolve_method_handle(&self, from: &'static Class, index: u32) -> Result<Ref, Thrown> {
        let file = from.file().expect("bytecode comes from a DEX file");
        self.constant(file, 1, index, || self.make_method_handle(from, file, index))
    }

    fn make_method_handle(
        &self,
        from: &'static Class,
        file: &'static DexFile,
        index: u32,
    ) -> Result<Ref, Thrown> {
        let item = file
            .dex
            .method_handle(index)
            .map_err(|e| self.throw("java/lang/ClassFormatError", &e.to_string()))?;
        let void = self.vm().primitive(b'V').expect("all primitive types exist");
        if item.kind < 4 {
            let (is_static, is_put) = (item.kind < 2, item.kind % 2 == 0);
            let f = self.resolve_field(from, item.member, is_static, is_put)?;
            let ty = self.type_class(f.class_static(), f.descriptor())?;
            let mut params = if is_static { vec![] } else { vec![f.class_static()] };
            if is_put {
                params.push(ty);
            }
            let shape = Shape { params, result: if is_put { void } else { ty } };
            let kind = match (is_static, is_put) {
                (true, true) => kind::PUT_STATIC,
                (true, false) => kind::GET_STATIC,
                (false, true) => kind::PUT,
                (false, false) => kind::GET,
            };
            return self.new_handle(self.number_of_field(f), kind, &shape);
        }
        let call = match item.kind {
            4 => Call::Static,
            8 => Call::Interface,
            6 | 7 => Call::Direct,
            _ => Call::Virtual,
        };
        let m = self.resolve_method(from, item.member, call)?;
        let class = m.class_static();
        let (params, ret) = m.types();
        let params: Vec<_> = params.iter().map(|p| self.type_class(class, p)).collect::<Result<_, _>>()?;
        let mut shape = Shape { params, result: self.type_class(class, ret)? };
        if item.kind == 6 {
            // The platform makes the handle, because it has to make the object too.
            let lookup = self.lookup_for(from)?;
            let find = "(Ljava/lang/Class;Ljava/lang/invoke/MethodType;)Ljava/lang/invoke/MethodHandle;";
            return self.call(lookup, "findConstructor", find, (class.object(), self.method_type(&shape)?));
        }
        if !m.is_static() {
            shape.params.insert(0, class);
        }
        let kind = match item.kind {
            4 => kind::STATIC,
            7 => kind::DIRECT,
            8 => kind::INTERFACE,
            _ => kind::VIRTUAL,
        };
        let handle = self.new_handle(i64::from(m.id), kind, &shape)?;
        if m.access & bareapk_dex::access::VARARGS == 0 {
            return Ok(handle);
        }
        let last = shape.params.last().map_or(Ref::NULL, |c| c.object());
        let collect = "(Ljava/lang/Class;)Ljava/lang/invoke/MethodHandle;";
        self.call(handle, "asVarargsCollector", collect, (last,))
    }

    fn new_handle(&self, member: i64, kind: i32, shape: &Shape) -> Result<Ref, Thrown> {
        let args = (member, kind, self.method_type(shape)?);
        self.new_object("java/lang/invoke/MethodHandleImpl", "(JILjava/lang/invoke/MethodType;)V", args)
    }

    fn lookup_for(&self, class: &'static Class) -> Result<Ref, Thrown> {
        self.new_object("java/lang/invoke/MethodHandles$Lookup", "(Ljava/lang/Class;)V", (class.object(),))
    }

    /// `invoke-custom`: a bootstrap method makes the call site once, and its target runs each time.
    pub(super) fn invoke_custom(&self, from: &'static Class, site: u32, args: &[u32]) -> Result<u64, Thrown> {
        let file = from.file().expect("bytecode comes from a DEX file");
        let bad = |e: bareapk_dex::Error| self.throw("java/lang/ClassFormatError", &e.to_string());
        let values: Vec<DexValue<'static>> =
            file.dex.call_site(site).map_err(bad)?.iter().collect::<Result<_, _>>().map_err(bad)?;
        let [DexValue::MethodHandle(bootstrap), DexValue::String(name), DexValue::MethodType(ty), extra @ ..] =
            &values[..]
        else {
            return Err(self.throw("java/lang/ClassFormatError", "a call site without a bootstrap method"));
        };
        let site = self.constant(file, 2, site, || {
            let handle = self.resolve_method_handle(from, *bootstrap)?;
            let list = self.ref_vec();
            list.push(self.lookup_for(from)?);
            list.push(self.resolve_string(file, *name)?);
            list.push(self.resolve_method_type(from, *ty)?);
            for v in extra {
                list.push(self.site_argument(from, file, *v)?);
            }
            let args = list.to_array(self.vm().known().object)?;
            let invoke = "([Ljava/lang/Object;)Ljava/lang/Object;";
            let made = self
                .call::<Ref>(handle, "invokeWithArguments", invoke, (args,))
                .map_err(|t| self.wrap_bootstrap(t))?;
            let call_site = self.find_class_static("java/lang/invoke/CallSite")?;
            if !self.is_instance(made, call_site) {
                let text = "the bootstrap method returned no call site";
                return Err(self.throw("java/lang/BootstrapMethodError", text));
            }
            Ok(made)
        })?;
        let target: Ref = self.call(site, "getTarget", "()Ljava/lang/invoke/MethodHandle;", ())?;
        let shape = self.shape_of_proto(from, *ty)?;
        self.invoke_handle_as(target, &shape, &split(&shape.params, args))
    }

    /// Exceptions of a bootstrap method that are no errors get wrapped.
    fn wrap_bootstrap(&self, thrown: Thrown) -> Thrown {
        let e = self.catch(thrown);
        if self.class_of(e).is_subclass_of(self.vm().known().error) {
            return self.throw_object(e);
        }
        match self.new_object("java/lang/BootstrapMethodError", "(Ljava/lang/Throwable;)V", (e,)) {
            Ok(w) => self.throw_object(w),
            Err(t) => t,
        }
    }

    fn site_argument(
        &self,
        from: &'static Class,
        file: &'static DexFile,
        v: DexValue<'static>,
    ) -> Result<Ref, Thrown> {
        match v {
            DexValue::Boolean(v) => self.box_value(v.into()),
            DexValue::Byte(v) => self.box_value(v.into()),
            DexValue::Short(v) => self.box_value(v.into()),
            DexValue::Char(v) => self.box_value(v.into()),
            DexValue::Int(v) => self.box_value(v.into()),
            DexValue::Long(v) => self.box_value(v.into()),
            DexValue::Float(v) => self.box_value(v.into()),
            DexValue::Double(v) => self.box_value(v.into()),
            DexValue::String(i) => self.resolve_string(file, i),
            DexValue::Type(i) => self.resolve_type(from, i).map(Class::object),
            DexValue::MethodType(i) => self.resolve_method_type(from, i),
            DexValue::MethodHandle(i) => self.resolve_method_handle(from, i),
            DexValue::Null => Ok(Ref::NULL),
            other => {
                let text = format!("a call site has an argument of a wrong kind: {other:?}");
                Err(self.throw("java/lang/ClassFormatError", &text))
            }
        }
    }

    /// The number that handles of the platform keep for a field. It is a place in the memory range, as for methods, so that
    /// it stays right in a start image.
    pub(crate) fn number_of_field(&self, field: &Field) -> i64 {
        at::offset_of(field).into()
    }

    pub(crate) fn field_of_number(&self, number: i64) -> &'static Field {
        // SAFETY: handles have only numbers from `number_of_field`, and fields live as long as the runtime.
        unsafe { &*self.at(number as u32).cast::<Field>() }
    }

    /// The member that a direct method handle stands for.
    pub(crate) fn handle_member(&self, handle: Ref) -> Result<Ref, Thrown> {
        let known = self.vm().known();
        let member: i64 = self.load_at(handle, known.handle_member, Relaxed);
        if self.load_at::<i32>(handle, known.handle_kind, Relaxed) >= kind::GET {
            return self.field_object(self.field_of_number(member));
        }
        // SAFETY: as in `invoke_handle`.
        self.method_object(unsafe { &*self.at(member as u32).cast::<Method>() })
    }
}
