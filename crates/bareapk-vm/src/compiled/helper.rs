//! Functions of the runtime that machine code calls. Each does what the interpreter does in the same case.
//!
//! All of them can throw, except where their description says that they cannot. Some start a collection or run other Java
//! code, so each call needs a site.

use std::sync::atomic::{AtomicU64, Ordering::*};

use super::bridge::{self, machine_fn};
use crate::class::Method;
use crate::class::resolve::Call;
use crate::interp::unwind::handler;
use crate::mem::sys;
use crate::object::Ref;
use crate::{Env, Thrown};

/// A function of the runtime. Its first argument is the environment. [`layout::ENV_HELPERS`](super::layout::ENV_HELPERS)
/// leads to a table with the addresses, so that code is the same in each process.
#[derive(Clone, Copy)]
pub struct Helper {
    /// The place in the table.
    pub number: usize,
    /// Letters of the arguments after the environment: `I` for 32 bits, `J` for 64 bits and addresses, `F` and `D`.
    pub args: &'static [u8],
    /// The same for the result, or `V`.
    pub result: u8,
}

/// An address in the table.
#[repr(transparent)]
pub(crate) struct Address(*const ());

// SAFETY: these are functions of the program, which any thread can call.
unsafe impl Sync for Address {}

trait Word {
    const LETTER: u8;
}

macro_rules! words {
    ($($t:ty = $letter:literal)*) => { $(impl Word for $t { const LETTER: u8 = $letter; })* };
}
words! { u32 = b'I' i32 = b'I' u64 = b'J' f32 = b'F' f64 = b'D' () = b'V' }

impl<T> Word for *const T {
    const LETTER: u8 = b'J';
}

macro_rules! helpers {
    ($($(#[$doc:meta])* $name:ident = |$env:ident $(, $arg:ident: $t:ty)*| -> $r:ty { $($body:tt)* })*) => {
        /// The places in the table.
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        enum Number { $($name,)* LEAVE, LAND }

        $(
            $(#[$doc])*
            pub const $name: Helper = Helper {
                number: Number::$name as usize,
                args: &[$(<$t as Word>::LETTER),*],
                result: <$r as Word>::LETTER,
            };
        )*

        /// The place of the address that takes calls of methods without machine code. It has the arguments of the method.
        pub(crate) const LEAVE: usize = Number::LEAVE as usize;

        /// Lets the current function return to where its caller handles exceptions. The argument is the frame pointer.
        pub const LAND: Helper = Helper { number: Number::LAND as usize, args: b"J", result: b'V' };

        pub(crate) static TABLE: [Address; Number::LAND as usize + 1] = [
            $({
                machine_fn! { fn code($env: &Env $(, $arg: $t)*) -> $r { $($body)* } }
                #[cfg(target_arch = "x86_64")]
                #[unsafe(naked)]
                unsafe extern "sysv64" fn bridge() { bridge::record!(code) }
                #[cfg(any(target_arch = "aarch64", target_arch = "riscv64"))]
                #[unsafe(naked)]
                unsafe extern "C" fn bridge() { bridge::record!(code) }
                #[cfg(not(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64")))]
                fn bridge() { bridge::record!(code) }
                Address(bridge as *const ())
            },)*
            Address(bridge::leave as *const ()),
            Address(bridge::land as *const ()),
        ];
    };
}

/// How a call reaches its method, for [`FIND_METHOD`] and [`NULL_CALL`].
pub mod call {
    pub const VIRTUAL: u32 = 0;
    pub const SUPER: u32 = 1;
    pub const DIRECT: u32 = 2;
    pub const STATIC: u32 = 3;
    pub const INTERFACE: u32 = 4;
}

fn call_of(number: u32) -> Call {
    match number {
        call::VIRTUAL => Call::Virtual,
        call::SUPER => Call::Super,
        call::DIRECT => Call::Direct,
        call::STATIC => Call::Static,
        _ => Call::Interface,
    }
}

/// The exception stays pending, and machine code looks there. So the value only has to exist.
fn done<T: Default>(result: Result<T, Thrown>) -> T {
    result.unwrap_or_default()
}

fn method_at(env: &Env, method: *const Method) -> &'static Method {
    // SAFETY: machine code passes methods of the runtime.
    env.keep_method(unsafe { &*method })
}

/// The words of a call, which machine code has put on its stack.
fn words_at<'a>(words: *const u32, count: usize) -> &'a [u32] {
    if count == 0 {
        return &[];
    }
    // SAFETY: machine code passes as many words as the instruction or the method says.
    unsafe { std::slice::from_raw_parts(words, count) }
}

helpers! {
    /// Lets a collection run. Does not throw. In a runtime that is over, the next call does.
    STOP = |env| -> () {
        env.stop_here();
        sys::clear_dead_stack();
    }

    /// The count of the code is full, see [`feedback`](super::feedback). The argument is the position of the loop that counted,
    /// or `u32::MAX`. The result is the address of better code for the rest of the activation, or zero. Does not throw.
    COUNTED = |env, loop_at: u32| -> u64 { env.count_is_full(loop_at) }

    /// For a method that starts with its stack pointer below the guard: lets a collection run, or throws `StackOverflowError`,
    /// or what ends the threads of a runtime that is over.
    START = |env| -> () {
        if env.poll.load(Relaxed) != 0 {
            env.stop_here();
            sys::clear_dead_stack();
        }
        if env.exception.get().is_null() && !env.has_host_stack() {
            let _ = env.throw_stack_overflow();
        }
    }

    /// Looks for a handler of the pending exception at a site. The low half is its number in the list of the instruction, the
    /// high half is the exception, which is not pending any more. Without a handler the low half is `u32::MAX`, and the
    /// exception stays pending.
    HANDLER = |env, site: u32| -> u64 {
        let exception = env.exception();
        let Some((unit, _)) = env.calling_unit() else { return u32::MAX.into() };
        let (method, pc) = unit.place(env.base, site).0;
        match handler(env, method, pc, env.class_of_static(exception), exception) {
            Some((n, _)) => {
                env.exception.set(Ref::NULL);
                u64::from(exception.offset()) << 32 | u64::from(n)
            }
            None => u32::MAX.into(),
        }
    }

    /// Reads a field that the compiler did not know, by its index. Throws for a null object.
    GET_FIELD = |env, index: u32, object: u32| -> u64 { env.note_miss(); done(env.get_field(index, object)) }
    PUT_FIELD = |env, index: u32, object: u32, raw: u64| -> () {
        env.note_miss();
        done(env.put_field(index, object, raw))
    }
    GET_STATIC = |env, index: u32| -> u64 { env.note_miss(); done(env.get_static(index)) }
    PUT_STATIC = |env, index: u32, raw: u64| -> () { env.note_miss(); done(env.put_static(index, raw)) }

    /// Throws what an access to an element of null or outside of the array throws. The last argument is 1 for a write.
    ELEMENT = |env, array: u32, index: u32, write: u32| -> () { let _ = env.throw_element(array, index, write != 0); }
    /// Throws if a value cannot be an element of an array. Both are not null.
    CHECK_ELEMENT = |env, value: u32, array: u32| -> () {
        let of = env.class_of_static(Ref::from_offset(array)).element();
        if !of.is_some_and(|c| env.class_of_static(Ref::from_offset(value)).is_subclass_of(c)) {
            let _ = env.throw_store(value, array);
        }
    }
    DIVISION = |env| -> () { let _ = env.throw_division(); }
    /// Throws for the length of null.
    NULL_LENGTH = |env| -> () { let _ = env.throw_null("Attempt to get length of null array"); }
    /// Throws for a call on null. The second argument is one of [`call`].
    NULL_CALL = |env, index: u32, how: u32| -> () { let _ = env.throw_null_call(index, call_of(how)); }
    THROW = |env, object: u32| -> () { let _ = env.throw_value(object); }

    /// Enters the monitor of an object, and throws for null.
    ENTER = |env, object: u32| -> () {
        if object == 0 {
            let _ = env.throw_null_lock();
        } else {
            // The exception stays pending.
            let _ = env.enter_block(Ref::from_offset(object));
        }
    }
    EXIT = |env, object: u32| -> () {
        if object == 0 {
            let _ = env.throw_null_lock();
        } else {
            // The exception stays pending.
            let _ = env.monitor_exit(Ref::from_offset(object));
        }
    }

    /// Throws if an object, which is not null, does not have the type of an index. Else the result is the number of its
    /// class.
    CHECK_CAST = |env, index: u32, object: u32| -> u32 {
        match env.check_cast(index, object) {
            Ok(()) => env.class_of_static(Ref::from_offset(object)).id,
            Err(_) => 0,
        }
    }
    /// 1 if an object has the type of an index, else 0. Null has none, but the type must exist.
    INSTANCE_OF = |env, index: u32, object: u32| -> u32 {
        if object == 0 {
            // The exception stays pending.
            let _ = env.resolve_type(env.current_class(), index);
            return 0;
        }
        done(env.instance_of(index, object)).into()
    }

    /// The same two for a class that is known. They never run Java code.
    CAST = |env, class: u32, object: u32| -> u32 {
        let (is, wanted) = (env.class_of_static(Ref::from_offset(object)), env.class_by_id(class));
        if !is.is_subclass_of(wanted) {
            let _ = env.throw_cast(is, wanted);
        }
        is.id
    }
    IS_INSTANCE = |env, class: u32, object: u32| -> u32 {
        env.class_of_static(Ref::from_offset(object)).is_subclass_of(env.class_by_id(class)).into()
    }

    /// `new` for the type of an index.
    NEW = |env, index: u32| -> u32 { env.note_miss(); done(env.new_instance(index)) }
    /// An object of an initialized class, all fields zero.
    NEW_OBJECT = |env, class: u32| -> u32 { done(env.alloc_initialized(env.class_by_id(class))).offset() }
    NEW_ARRAY_OF = |env, index: u32, length: i32| -> u32 { env.note_miss(); done(env.new_array_of(index, length)) }
    NEW_ARRAY = |env, class: u32, length: i32| -> u32 {
        done(env.alloc_array(env.class_by_id(class), length)).offset()
    }
    /// `filled-new-array` with the words of its elements.
    FILLED_ARRAY = |env, index: u32, words: *const u32, count: u32| -> u32 {
        done(env.filled_array_of(index, words_at(words, count as usize)))
    }
    /// Copies the data behind the instruction to an array.
    FILL_ARRAY = |env, array: u32| -> () { done(env.fill_array(array)) }

    /// The string of an index.
    STRING = |env, index: u32| -> u32 {
        env.note_miss();
        let file = env.current_class().file().expect("machine code comes from a DEX file");
        done(env.resolve_string(file, index)).offset()
    }
    /// The `Class` object for the type of an index.
    CLASS = |env, index: u32| -> u32 {
        env.note_miss();
        env.resolve_type(env.current_class(), index).map_or(0, |c| c.object().offset())
    }
    /// Runs the static initializer of a class if that has not happened yet.
    INITIALIZE = |env, class: u32| -> () { done(env.initialize(env.class_by_id(class))) }

    /// Finds the method for a call by its index, does everything that comes before the call, and gives its address, or zero
    /// after an exception. The arguments are the index, one of [`call`], and the object, which counts for no static call.
    FIND_METHOD = |env, index: u32, how: u32, object: u32| -> u64 {
        env.note_miss();
        env.find_target(index, call_of(how), object).map_or(0, |m| std::ptr::from_ref(m) as u64)
    }
    /// The method that an object of a class has for a method of an interface. The cell remembers the last answer: the class in
    /// the low half and the offset of the method in the high half.
    FIND_INTERFACE = |env, class: u32, method: *const Method, cell: *const AtomicU64| -> u64 {
        match env.find_interface(env.class_by_id(class), method_at(env, method)) {
            Ok(m) => {
                // SAFETY: the cell belongs to the machine code that calls, and lives as long as it.
                unsafe { &*cell }.store(u64::from(m.id) << 32 | u64::from(class), Relaxed);
                std::ptr::from_ref(m) as u64
            }
            Err(_) => 0,
        }
    }
    /// The string for a call of a constructor of `String` by its index. The words are the arguments of the call.
    NEW_STRING = |env, index: u32, words: *const u32, count: u32| -> u32 {
        let init = env.resolve_method(env.current_class(), index, Call::Direct);
        done(init.and_then(|init| env.make_string(init, words_at(words, count as usize))))
    }
    /// `invoke-polymorphic`, `invoke-custom`, `const-method-handle` and `const-method-type` at the current site.
    DYNAMIC = |env, words: *const u32| -> u64 {
        done(env.current_insn().and_then(|i| env.dynamic_of(&i, words_at(words, i.arg_count.into()))))
    }

    /// Notes in a cell where the variable of a `VarHandle` is, for the next calls at the current site. Does not throw.
    LEARN_VARIABLE = |env, handle: u32, cell: u32| -> () { env.learn_variable(Ref::from_offset(handle), cell) }

    /// `a % b`. Does not throw.
    REMAINDER_F = |_env, a: f32, b: f32| -> f32 { a % b }
    REMAINDER_D = |_env, a: f64, b: f64| -> f64 { a % b }
}

impl Env {
    fn find_target(&self, index: u32, how: Call, object: u32) -> Result<&'static Method, Thrown> {
        let from = self.current_class();
        let m = self.resolve_method(from, index, how)?;
        if how == Call::Static {
            self.initialize(m.class_static())?;
            return Ok(m);
        }
        if object == 0 {
            return Err(self.throw_null_call(index, how));
        }
        let class = self.class_of_static(Ref::from_offset(object));
        match how {
            Call::Virtual => Ok(class.select(m)),
            Call::Super => self.select_super(from, m),
            Call::Interface => self.find_interface(class, m),
            _ => Ok(m),
        }
    }
}
