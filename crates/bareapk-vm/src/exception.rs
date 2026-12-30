//! Exceptions: throwing them from Rust, stack traces, and their text.

use std::sync::atomic::Ordering::Relaxed;

use crate::class::{Class, Method, mflag};
use crate::env::NotSend;
use crate::interp::frame::Frame;
use crate::object::{JavaType, Ref, Value};
use crate::{Env, Thrown as Error};

/// Proof that an exception is pending on this thread.
///
/// Only the methods of [`Env`] that throw make one. A native function that gets one returns it with `?` or
/// `Err(thrown)`, and the exception goes on in the Java code that called. [`Env::catch`] ends it. While it is pending,
/// call no other Java code.
#[must_use = "an exception is pending: return it or catch it"]
pub struct Thrown(NotSend);

impl std::fmt::Debug for Thrown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Thrown")
    }
}

/// A place in the code as a stack trace shows it.
pub(crate) fn place_text(method: &Method, pc: u32) -> String {
    let place = match (method.class().source_file(), method.line(pc)) {
        _ if method.is_native() => "Native Method".to_string(),
        (Some(f), Some(l)) => format!("{f}:{l}"),
        (Some(f), None) => f,
        (None, _) => "Unknown Source".to_string(),
    };
    format!("{}.{}({place})", method.class().name(), method.name())
}

impl Env {
    /// The pending exception, or null.
    #[inline(always)]
    pub fn exception(&self) -> Ref {
        self.exception.get()
    }

    /// Proof of an exception that is pending already.
    pub(crate) fn pending(&self) -> Error {
        debug_assert!(!self.exception.get().is_null() || !self.vm().is_ready());
        Thrown(std::marker::PhantomData)
    }

    /// The result of code that reports by the pending exception only.
    pub(crate) fn checked<T>(&self, value: T) -> Result<T, Error> {
        if self.exception.get().is_null() { Ok(value) } else { Err(self.pending()) }
    }

    /// Throws an object, which must be a `Throwable`.
    pub fn throw_object(&self, exception: Ref) -> Error {
        debug_assert!(self.is_instance(exception, self.vm().known().throwable));
        self.exception.set(exception);
        self.pending()
    }

    /// Makes an exception and throws it: `Err(env.throw("java/io/IOException", "disk is full"))`. An empty text gives
    /// an exception without a message.
    pub fn throw(&self, class: &str, message: &str) -> Error {
        if !self.vm().is_ready() {
            let mut early = self.vm().early_error.lock().unwrap_or_else(|e| e.into_inner());
            early.get_or_insert_with(|| format!("{class}: {message}"));
            return Thrown(std::marker::PhantomData);
        }
        match self.make_exception(class, message) {
            Ok(e) => self.throw_object(e),
            // Making it failed with another exception, which is as good a report.
            Err(other) => other,
        }
    }

    fn make_exception(&self, class: &str, message: &str) -> Result<Ref, Error> {
        // The reserves of the stacks are for this.
        let Some(_reserve) = self.use_reserve() else {
            return self.bare_exception(class, message);
        };
        (|| {
            if message.is_empty() {
                return self.new_object(class, "()V", ());
            }
            let text = self.new_string(message)?;
            let class = self.find_class_static(class)?;
            for (descriptor, two) in [
                ("(Ljava/lang/String;)V", false),
                ("(Ljava/lang/String;Ljava/lang/Throwable;)V", true),
                ("(Ljava/lang/Object;)V", false),
            ] {
                if class.find_own_method("<init>", descriptor).is_some() {
                    return if two {
                        self.new_object_of(class, descriptor, (text, Ref::NULL))
                    } else {
                        self.new_object_of(class, descriptor, (text,))
                    };
                }
            }
            let e = self.new_object_of(class, "()V", ())?;
            self.set_field(e, "detailMessage", text)?;
            Ok(e)
        })()
    }

    /// An exception without a call of its constructor, for the time when even the reserve of the stack is used up.
    fn bare_exception(&self, class: &str, message: &str) -> Result<Ref, Error> {
        let e = self.alloc_object(self.find_class_static(class)?)?;
        self.set_field(e, "detailMessage", self.new_string(message)?)?;
        self.set_field(e, "cause", e)?;
        self.set_field(
            e,
            "stackTrace",
            self.static_field::<Ref>("libcore/util/EmptyArray", "STACK_TRACE_ELEMENT")?,
        )?;
        let trace = self.capture(self.frames())?;
        self.set_field(e, "backtrace", trace)?;
        Ok(e)
    }

    /// Throws `NullPointerException`.
    pub fn throw_null(&self, message: &str) -> Error {
        self.throw("java/lang/NullPointerException", message)
    }

    /// Throws `IllegalArgumentException`.
    pub fn throw_argument(&self, message: &str) -> Error {
        self.throw("java/lang/IllegalArgumentException", message)
    }

    /// Throws `IllegalStateException`.
    pub fn throw_state(&self, message: &str) -> Error {
        self.throw("java/lang/IllegalStateException", message)
    }

    /// Throws `java.io.IOException`.
    pub fn throw_io(&self, message: &str) -> Error {
        self.throw("java/io/IOException", message)
    }

    /// Ends the pending exception and returns it.
    pub fn catch(&self, _thrown: Error) -> Ref {
        self.exception.replace(Ref::NULL)
    }

    /// Runs Java code whose exceptions do not matter. Returns None after one, and writes it to the log of the host.
    pub fn ignore<T>(&self, result: Result<T, Error>) -> Option<T> {
        match result {
            Ok(v) => Some(v),
            Err(t) => {
                let e = self.catch(t);
                eprintln!("ignored: {}", self.describe(e));
                None
            }
        }
    }

    /// The text of an exception with its stack trace and causes, for logs and messages.
    pub fn describe(&self, exception: Ref) -> String {
        if exception.is_null() {
            return "no exception".into();
        }
        let mut out = String::new();
        let mut e = exception;
        for depth in 0..8 {
            if depth > 0 {
                out.push_str("\nCaused by: ");
            }
            out.push_str(&self.class_of(e).name());
            let message = self.peek_ref(e, "detailMessage").and_then(Ref::non_null);
            if let Some(m) = message {
                out.push_str(": ");
                out.push_str(&self.text(m).to_string());
            }
            for (method, pc) in self.backtrace_of(e) {
                out.push_str(&format!("\n\tat {}", place_text(method, pc)));
            }
            // Some classes had a field of their own before `Throwable` got causes.
            let causes = ["cause", "exception", "target"].map(|f| self.peek_ref(e, f).unwrap_or_default());
            match causes.into_iter().find(|c| !c.is_null() && *c != e) {
                Some(cause) => e = cause,
                None => break,
            }
        }
        out
    }

    /// Reads a reference by the name of its field, without an exception if there is no such field.
    fn peek_ref(&self, object: Ref, name: &str) -> Option<Ref> {
        let f = self.class_of_static(object).find_field(name, Some(b'L')).filter(|f| !f.is_static())?;
        Some(self.load_at(object, f.offset, Relaxed))
    }

    pub(crate) fn describe_pending(&self) -> String {
        let e = self.exception.replace(Ref::NULL);
        self.describe(e)
    }

    /// The methods that are active on this thread, the youngest first, with positions in their code.
    pub(crate) fn frames(&self) -> impl Iterator<Item = (&'static Method, u32)> + '_ {
        let mut frame = self.frame.get();
        let mut inlined = None;
        std::iter::from_fn(move || {
            // SAFETY: the frames of this thread are valid until their methods return.
            let f: &Frame = unsafe { frame.as_ref()? };
            let Some((unit, site)) = f.compiled(self.base) else {
                frame = f.prev;
                return Some(f.place(self.base));
            };
            let (place, caller) = unit.place(self.base, inlined.unwrap_or(site));
            inlined = caller;
            if caller.is_none() {
                frame = f.prev;
            }
            Some(place)
        })
    }

    /// The method that called the current native method, not counting reflection and hidden methods.
    pub(crate) fn caller(&self, skip: usize) -> Option<&'static Method> {
        self.frames().map(|f| f.0).filter(|m| m.access & mflag::HIDDEN == 0).nth(skip)
    }

    /// The active methods as pairs of numbers, for the `backtrace` field.
    pub(crate) fn capture(&self, frames: impl Iterator<Item = (&'static Method, u32)>) -> Result<Ref, Error> {
        let pairs: Vec<i32> = frames.take(4096).flat_map(|(m, pc)| [m.id as i32, pc as i32]).collect();
        self.new_array_from(&pairs)
    }

    pub(crate) fn backtrace_of(&self, exception: Ref) -> Vec<(&'static Method, u32)> {
        let at = self.vm().known().backtrace;
        let data: Ref = self.load_at(exception, at, Relaxed);
        self.frames_of(data)
    }

    pub(crate) fn frames_of(&self, data: Ref) -> Vec<(&'static Method, u32)> {
        if data.is_null() || self.class_of(data).letter != b'I' || !self.class_of(data).is_array() {
            return Vec::new();
        }
        let words = self.read_array::<i32>(data).unwrap_or_default();
        let method = |id: i32| {
            // SAFETY: `capture` wrote the number of a method.
            unsafe { &*self.at(id as u32).cast::<Method>() }
        };
        words.as_chunks::<2>().0.iter().map(|[m, pc]| (method(*m), *pc as u32)).collect()
    }

    // --- Boxes ---

    /// Puts a primitive value into its object: an `int` into an `Integer`. A reference stays what it is.
    pub fn box_value(&self, value: Value) -> Result<Ref, Error> {
        let raw = value.to_raw();
        let made = |class: &str, d: &str| {
            let class = self.find_class_static(class)?;
            let m = class.find_own_method("valueOf", d).expect("each box class has `valueOf`");
            self.initialize(class)?;
            self.invoke_raw(m, &[raw as u32, (raw >> 32) as u32][..m.ins.into()]).map(Ref::from_raw)
        };
        match value {
            Value::Void => Ok(Ref::NULL),
            Value::Ref(r) => Ok(r),
            Value::Boolean(_) => made("java/lang/Boolean", "(Z)Ljava/lang/Boolean;"),
            Value::Byte(_) => made("java/lang/Byte", "(B)Ljava/lang/Byte;"),
            Value::Char(_) => made("java/lang/Character", "(C)Ljava/lang/Character;"),
            Value::Short(_) => made("java/lang/Short", "(S)Ljava/lang/Short;"),
            Value::Int(_) => made("java/lang/Integer", "(I)Ljava/lang/Integer;"),
            Value::Long(_) => made("java/lang/Long", "(J)Ljava/lang/Long;"),
            Value::Float(_) => made("java/lang/Float", "(F)Ljava/lang/Float;"),
            Value::Double(_) => made("java/lang/Double", "(D)Ljava/lang/Double;"),
        }
    }

    /// The primitive value in an object such as an `Integer`. None if the object is something else.
    pub fn unbox(&self, object: Ref) -> Option<Value> {
        if object.is_null() {
            return None;
        }
        let class: &Class = self.class_of(object);
        let letter = match class.descriptor() {
            b"Ljava/lang/Boolean;" => b'Z',
            b"Ljava/lang/Byte;" => b'B',
            b"Ljava/lang/Character;" => b'C',
            b"Ljava/lang/Short;" => b'S',
            b"Ljava/lang/Integer;" => b'I',
            b"Ljava/lang/Long;" => b'J',
            b"Ljava/lang/Float;" => b'F',
            b"Ljava/lang/Double;" => b'D',
            _ => return None,
        };
        let f = self.field_named(self.class_of_static(object), "value", letter, false).ok()?;
        Some(self.load_value(object, f.offset, letter, Relaxed))
    }

    pub(crate) fn load_value(
        &self,
        object: Ref,
        offset: u32,
        letter: u8,
        order: std::sync::atomic::Ordering,
    ) -> Value {
        match letter {
            b'Z' => Value::Boolean(self.load_at(object, offset, order)),
            b'B' => Value::Byte(self.load_at(object, offset, order)),
            b'C' => Value::Char(self.load_at(object, offset, order)),
            b'S' => Value::Short(self.load_at(object, offset, order)),
            b'I' => Value::Int(self.load_at(object, offset, order)),
            b'J' => Value::Long(self.load_at(object, offset, order)),
            b'F' => Value::Float(self.load_at(object, offset, order)),
            b'D' => Value::Double(self.load_at(object, offset, order)),
            _ => Value::Ref(self.load_at(object, offset, order)),
        }
    }

    pub(crate) fn store_value(
        &self,
        object: Ref,
        offset: u32,
        value: Value,
        order: std::sync::atomic::Ordering,
    ) {
        match value {
            Value::Void => {}
            Value::Boolean(v) => self.store_at(object, offset, v, order),
            Value::Byte(v) => self.store_at(object, offset, v, order),
            Value::Char(v) => self.store_at(object, offset, v, order),
            Value::Short(v) => self.store_at(object, offset, v, order),
            Value::Int(v) => self.store_at(object, offset, v, order),
            Value::Long(v) => self.store_at(object, offset, v, order),
            Value::Float(v) => self.store_at(object, offset, v, order),
            Value::Double(v) => self.store_at(object, offset, v, order),
            Value::Ref(v) => self.store_at(object, offset, v, order),
        }
    }
}
