//! `java.lang`: objects, system, exceptions, numbers.

use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::class::{Class, Method, flag, source_name};
use crate::mem::mark::object_size;
use crate::object::{ARRAY_LENGTH, CLASS_WORD, LOCK_WORD, Ref, array_data, shift_of};
use crate::{Env, Registry, Thrown, Vm};

pub(super) fn register(reg: &mut Registry) {
    reg.class("com/android/i18n/util/Log").method(
        "log",
        "(ILjava/lang/String;Ljava/lang/Throwable;)V",
        log_i18n,
    );
    reg.class("java/lang/Object")
        .replace("getClass", "()Ljava/lang/Class;", |env: &Env, this: Ref| env.class_of(this).object())
        .replace("identityHashCode", "(Ljava/lang/Object;)I", |env: &Env, o: Ref| env.identity_hash(o))
        .method("identityHashCodeNative", "(Ljava/lang/Object;)I", |env: &Env, o: Ref| env.identity_hash(o))
        .method("internalClone", "()Ljava/lang/Object;", clone)
        .method("notify", "()V", |env: &Env, this: Ref| env.monitor_notify(this, false))
        .method("notifyAll", "()V", |env: &Env, this: Ref| env.monitor_notify(this, true))
        .method("wait", "(JI)V", wait);
    reg.class("java/lang/System")
        .method("arraycopy", "(Ljava/lang/Object;ILjava/lang/Object;II)V", arraycopy)
        .method("arraycopyBooleanUnchecked", "([ZI[ZII)V", arraycopy)
        .method("arraycopyByteUnchecked", "([BI[BII)V", arraycopy)
        .method("arraycopyCharUnchecked", "([CI[CII)V", arraycopy)
        .method("arraycopyShortUnchecked", "([SI[SII)V", arraycopy)
        .method("arraycopyIntUnchecked", "([II[III)V", arraycopy)
        .method("arraycopyLongUnchecked", "([JI[JII)V", arraycopy)
        .method("arraycopyFloatUnchecked", "([FI[FII)V", arraycopy)
        .method("arraycopyDoubleUnchecked", "([DI[DII)V", arraycopy)
        .method("currentTimeMillis", "()J", |_: &Env| since_epoch().as_millis() as i64)
        .method("nanoTime", "()J", |env: &Env| env.vm().nano_time())
        .method("mapLibraryName", "(Ljava/lang/String;)Ljava/lang/String;", |_: &Env, n: String| {
            format!("lib{n}.so")
        })
        .method("log", "(CLjava/lang/String;Ljava/lang/Throwable;)V", log)
        .method("specialProperties", "()[Ljava/lang/String;", special_properties)
        .method("setIn0", "(Ljava/io/InputStream;)V", |env: &Env, s: Ref| {
            env.set_static_field("java/lang/System", "in", s)
        })
        .method("setOut0", "(Ljava/io/PrintStream;)V", |env: &Env, s: Ref| {
            env.set_static_field("java/lang/System", "out", s)
        })
        .method("setErr0", "(Ljava/io/PrintStream;)V", |env: &Env, s: Ref| {
            env.set_static_field("java/lang/System", "err", s)
        });
    reg.class("java/lang/Runtime")
        .method("nativeExit", "(I)V", |env: &Env, code: i32| {
            env.vm().exit(code);
            env.stay();
        })
        .method("nativeGc", "()V", |env: &Env, _: Ref| env.collect_garbage())
        .method(
            "nativeLoad",
            "(Ljava/lang/String;Ljava/lang/ClassLoader;Ljava/lang/Class;)Ljava/lang/String;",
            load,
        )
        .method("freeMemory", "()J", |env: &Env, _: Ref| {
            let heap = env.vm().heap();
            (footprint(env) - heap.used().min(footprint(env))) as i64
        })
        .method("totalMemory", "()J", |env: &Env, _: Ref| footprint(env) as i64)
        .method("maxMemory", "()J", |env: &Env, _: Ref| env.vm().heap().max() as i64);
    reg.class("java/lang/Throwable")
        .method("nativeFillInStackTrace", "()Ljava/lang/Object;", fill_in_stack_trace)
        .method(
            "nativeGetStackTrace",
            "(Ljava/lang/Object;)[Ljava/lang/StackTraceElement;",
            |env: &Env, data: Ref| env.stack_trace_elements(&env.frames_of(data)),
        );
    reg.class("java/lang/Double")
        .method("doubleToRawLongBits", "(D)J", |_: &Env, v: f64| v.to_bits() as i64)
        .method("longBitsToDouble", "(J)D", |_: &Env, v: i64| f64::from_bits(v as u64));
    reg.class("java/lang/Float")
        .method("floatToRawIntBits", "(F)I", |_: &Env, v: f32| v.to_bits() as i32)
        .method("intBitsToFloat", "(I)F", |_: &Env, v: i32| f32::from_bits(v as u32));
    reg.class("java/lang/Package")
        .method("getSystemPackage0", "(Ljava/lang/String;)Ljava/lang/String;", |_: &Env, _: Ref| Ref::NULL)
        .method("getSystemPackages0", "()[Ljava/lang/String;", |env: &Env| env.new_string_array::<&str>(&[]));
    reg.class("java/lang/ProcessEnvironment").method("environ", "()[[B", environ);
    reg.class("java/io/ObjectStreamClass").method(
        "hasStaticInitializer",
        "(Ljava/lang/Class;Z)Z",
        |env: &Env, c: Ref, inherited: bool| {
            let own = |c: &Class| c.methods().iter().any(|m| m.name_bytes() == b"<clinit>");
            let mut up = Some(env.class_static(c));
            while let Some(c) = up {
                if own(c) || !inherited {
                    return own(c);
                }
                up = c.parent();
            }
            false
        },
    );
    reg.class("java/io/ObjectInputStream")
        .method(
            "bytesToFloats",
            "([BI[FII)V",
            |env: &Env, from: Ref, at: i32, to: Ref, start: i32, n: i32| {
                let bytes = env.array_range::<i8>(from, at, n.saturating_mul(4))?;
                let out = env.array_range::<f32>(to, start, n)?;
                (0..n as usize).for_each(|i| {
                    out.set(i, f32::from_be_bytes(std::array::from_fn(|j| bytes.get(i * 4 + j) as u8)))
                });
                Ok(())
            },
        )
        .method(
            "bytesToDoubles",
            "([BI[DII)V",
            |env: &Env, from: Ref, at: i32, to: Ref, start: i32, n: i32| {
                let bytes = env.array_range::<i8>(from, at, n.saturating_mul(8))?;
                let out = env.array_range::<f64>(to, start, n)?;
                (0..n as usize).for_each(|i| {
                    out.set(i, f64::from_be_bytes(std::array::from_fn(|j| bytes.get(i * 8 + j) as u8)))
                });
                Ok(())
            },
        );
    reg.class("java/io/ObjectOutputStream")
        .method(
            "floatsToBytes",
            "([FI[BII)V",
            |env: &Env, from: Ref, start: i32, to: Ref, at: i32, n: i32| {
                let values = env.array_range::<f32>(from, start, n)?;
                let out = env.array_range::<i8>(to, at, n.saturating_mul(4))?;
                (0..n as usize).for_each(|i| out.write(i * 4, &values.get(i).to_be_bytes().map(|b| b as i8)));
                Ok(())
            },
        )
        .method(
            "doublesToBytes",
            "([DI[BII)V",
            |env: &Env, from: Ref, start: i32, to: Ref, at: i32, n: i32| {
                let values = env.array_range::<f64>(from, start, n)?;
                let out = env.array_range::<i8>(to, at, n.saturating_mul(8))?;
                (0..n as usize).for_each(|i| out.write(i * 8, &values.get(i).to_be_bytes().map(|b| b as i8)));
                Ok(())
            },
        );
    reg.class("jdk/internal/misc/VM").method("getNanoTimeAdjustment", "(J)J", |_: &Env, offset: i64| {
        let now = since_epoch();
        let seconds = now.as_secs() as i64 - offset;
        // The answer must fit into 64 bits, and -1 says that it does not.
        if seconds.unsigned_abs() >= 1 << 32 {
            -1
        } else {
            seconds * 1_000_000_000 + i64::from(now.subsec_nanos())
        }
    });
    math(reg);
}

fn since_epoch() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

/// What the heap could use without growing, for programs that compute how much is free.
fn footprint(env: &Env) -> usize {
    let heap = env.vm().heap();
    (heap.used() * 3 / 2).max(16 << 20).min(heap.max())
}

fn clone(env: &Env, this: Ref) -> Result<Ref, Thrown> {
    let class = env.class_of_static(this);
    let size = object_size(env.vm(), this.offset());
    let Some(p) = env.alloc_words(size) else { return Err(env.throw_no_memory(size as usize)) };
    let copy = Ref::from_offset(p);
    for at in (LOCK_WORD + 4..size).step_by(4) {
        env.store_at::<i32>(copy, at, env.load_at(this, at, Relaxed), Relaxed);
    }
    env.store_at(copy, CLASS_WORD, class.id as i32, Relaxed);
    if class.flags & flag::FINALIZABLE != 0 {
        env.invoke_raw(env.vm().known().finalizer_add, &[p])?;
    }
    Ok(copy)
}

fn wait(env: &Env, this: Ref, ms: i64, ns: i32) -> Result<(), Thrown> {
    if ms < 0 || !(0..1_000_000).contains(&ns) {
        return Err(env.throw_argument(&format!("timeout arguments out of range: ms={ms} ns={ns}")));
    }
    let until = if ms == 0 && ns == 0 { None } else { deadline(ms, ns) };
    env.monitor_wait(this, until)
}

/// None if the time is so far away that it never comes.
pub(super) fn deadline(ms: i64, ns: i32) -> Option<Instant> {
    Instant::now()
        .checked_add(Duration::from_millis(ms.max(0) as u64) + Duration::from_nanos(ns.max(0) as u64))
}

pub(super) fn arraycopy(
    env: &Env,
    from: Ref,
    start: i32,
    to: Ref,
    at: i32,
    count: i32,
) -> Result<(), Thrown> {
    if from.is_null() || to.is_null() {
        return Err(env.throw_null(if from.is_null() { "src == null" } else { "dst == null" }));
    }
    let (a, b) = (env.class_of_static(from), env.class_of_static(to));
    for (class, name) in [(a, "source"), (b, "destination")] {
        if !class.is_array() {
            let text = format!("{name} of type {} is not an array", class.name());
            return Err(env.throw("java/lang/ArrayStoreException", &text));
        }
    }
    let (from_len, to_len): (i32, i32) =
        (env.load_at(from, ARRAY_LENGTH, Relaxed), env.load_at(to, ARRAY_LENGTH, Relaxed));
    if start < 0 || at < 0 || count < 0 || start > from_len - count || at > to_len - count {
        let text =
            format!("src.length={from_len} srcPos={start} dst.length={to_len} dstPos={at} length={count}");
        return Err(env.throw("java/lang/ArrayIndexOutOfBoundsException", &text));
    }
    if a.letter != b.letter {
        let [a, b] = [a, b].map(|c| source_name(c.desc()));
        let text = format!("Incompatible types: src={a}, dst={b}");
        return Err(env.throw("java/lang/ArrayStoreException", &text));
    }
    let shift = shift_of(a.letter);
    let place = |array: Ref, i: i32| env.at(array.offset() + array_data(shift) + ((i as u32) << shift));
    let (p, q, n) = (place(from, start), place(to, at), count as usize);
    let checked = a.letter == b'L' && !fits(a, b);
    if a.letter == b'L' {
        // As for each store of a reference: whoever finds one must see the object behind it complete.
        std::sync::atomic::fence(Release);
    }
    if checked {
        for i in 0..count {
            let v: Ref = env.load_at(from, array_data(2) + (start + i) as u32 * 4, Relaxed);
            let element = b.element().expect("an array has a type of elements");
            if !v.is_null() && !env.class_of_static(v).is_subclass_of(element) {
                let text = format!(
                    "source[{}] of type {} cannot be stored in destination array of type {}",
                    start + i,
                    env.class_of(v).name(),
                    crate::class::source_name(b.desc())
                );
                return Err(env.throw("java/lang/ArrayStoreException", &text));
            }
            env.store_at(to, array_data(2) + (at + i) as u32 * 4, v, Relaxed);
        }
        return Ok(());
    }
    // SAFETY: both ranges are inside of their arrays, and the elements have the same size.
    unsafe {
        match shift {
            // Whole elements at once, so that another thread never sees a half of a reference or a number.
            0 => std::ptr::copy(p, q, n),
            1 => std::ptr::copy(p.cast::<u16>(), q.cast(), n),
            2 => std::ptr::copy(p.cast::<u32>(), q.cast(), n),
            _ => std::ptr::copy(p.cast::<u64>(), q.cast(), n),
        }
    }
    if a.letter == b'L' {
        env.note_refs(to);
    }
    Ok(())
}

fn fits(from: &Class, to: &Class) -> bool {
    from == to || matches!((from.component(), to.component()), (Some(a), Some(b)) if a.is_subclass_of(b))
}

/// `com.android.i18n.util.Log` counts its levels as `android.util.Log` does.
fn log_i18n(env: &Env, level: i32, text: Option<String>, error: Ref) {
    let letter = b"??VDIWEA".get(level.max(0) as usize).copied().unwrap_or(b'?');
    log(env, letter.into(), text, error);
}

/// Where the platform writes its own lines.
#[derive(Default)]
struct Output {
    /// The last line, and how often it came again since then.
    last: std::sync::Mutex<(String, u64)>,
    /// None for the error stream of the program.
    to: std::sync::OnceLock<LineSink>,
}

type LineSink = Box<dyn Fn(char, &str) + Send + Sync>;

impl Vm {
    /// Gives the lines of `System.logW` and the like to `to`, with the letter of their level. A stream of the program can be
    /// slow, and a thread of the app would wait for it. Only the first call counts.
    pub fn log_to(&self, to: impl Fn(char, &str) + Send + Sync + 'static) {
        let _ = self.extension::<Output>().to.set(Box::new(to));
    }
}

/// Equal lines after each other become one with their number, as the log of a phone has them. Some code of the platform writes
/// the same line for each character of a text.
fn log(env: &Env, level: u16, text: Option<String>, error: Ref) {
    if env.vm().makes_start_image() {
        // Only finalizers come here then, with complaints about files that nobody has closed.
        return;
    }
    let level = char::from_u32(level.into()).unwrap_or('?');
    let mut text = text.unwrap_or_default();
    let output = env.vm().extension::<Output>();
    let write = |text: &str| match output.to.get() {
        Some(to) => to(level, text),
        None => eprintln!("{level} System: {text}"),
    };
    let again = {
        let mut last = output.last.lock().unwrap_or_else(|e| e.into_inner());
        if last.0 == text && error.is_null() {
            last.1 += 1;
            return;
        }
        std::mem::replace(&mut *last, (text.clone(), 0)).1
    };
    if again > 0 {
        write(&format!("the last line came {again} more times"));
    }
    if !error.is_null() {
        text = format!("{text}\n{}", env.describe(error));
    }
    write(&text);
}

fn special_properties(env: &Env) -> Result<Ref, Thrown> {
    env.new_string_array(&[
        format!("user.dir={}", String::from_utf8_lossy(&env.vm().os().getcwd())),
        "java.library.path=/system/lib64:/system_ext/lib64".into(),
        "android.zlib.version=1.2.13".into(),
        "android.openssl.version=OpenSSL 1.1.1 (compatible; BoringSSL)".into(),
    ])
}

fn environ(env: &Env) -> Result<Ref, Thrown> {
    let pairs = [
        ("PATH", "/product/bin:/apex/com.android.runtime/bin:/system/bin"),
        ("ANDROID_ROOT", "/system"),
        ("ANDROID_DATA", "/data"),
        ("TMPDIR", "/data/local/tmp"),
    ];
    let byte = env.vm().primitive(b'B').expect("all primitive types exist");
    let list = env.ref_vec();
    for text in pairs.iter().flat_map(|(k, v)| [*k, *v]) {
        let bytes: Vec<i8> = text.bytes().map(|b| b as i8).collect();
        list.push(env.new_array_from(&bytes)?);
    }
    list.to_array(env.array_of(byte)?)
}

fn load(env: &Env, path: String, loader: Ref, caller: Ref) -> Result<Option<String>, Thrown> {
    // The libraries of the platform are the Rust code of this program.
    if env.loader_of_object(loader)?.is_boot() {
        return Ok(None);
    }
    let caller = caller.non_null().map(|c| env.class_from_object(c));
    Ok(match env.vm().linker.get() {
        Some(l) => l.load(env, &path, loader, caller).err(),
        None => Some(format!("dlopen failed: this runtime has no loader for native libraries ({path})")),
    })
}

fn fill_in_stack_trace(env: &Env) -> Result<Ref, Thrown> {
    let throwable = env.vm().known().throwable;
    let making = |m: &Method| {
        m.class().is_subclass_of(throwable) && (m.is_constructor() || m.name_bytes() == b"fillInStackTrace")
    };
    // The first activation is this native method.
    env.capture(env.frames().skip(1).skip_while(|(m, _)| making(m)))
}

impl Env {
    pub(super) fn stack_trace_elements(&self, frames: &[(&'static Method, u32)]) -> Result<Ref, Thrown> {
        let class = self.find_class_static("java/lang/StackTraceElement")?;
        let init =
            self.method(class, "<init>", "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;I)V")?;
        let array = self.new_object_array(class, frames.len())?;
        for (i, (m, pc)) in frames.iter().enumerate() {
            let name = self.class_name(m.class_static())?;
            let method = self.intern_literal(m.name_bytes())?;
            let file = match m.class().source_file() {
                Some(f) => self.new_string(&f)?,
                None => Ref::NULL,
            };
            // Java has -2 for native methods and other negative numbers for unknown lines.
            let line = if m.is_native() { -2 } else { m.line(*pc).map_or(-1, |l| l as i32) };
            let element = self.alloc_object(class)?;
            self.invoke::<()>(init, element, (name, method, file, line))?;
            self.store_at(array, array_data(2) + i as u32 * 4, element, Relaxed);
        }
        Ok(array)
    }

    /// The string that `Class.getName` returns, made once for each class.
    pub(crate) fn class_name(&self, class: &'static Class) -> Result<Ref, Thrown> {
        let at = self.vm().known().class_name;
        let known: Ref = self.load_at(class.object(), at, Acquire);
        if !known.is_null() {
            return Ok(known);
        }
        let name = self.intern(self.new_string(&class.name())?);
        self.store_at(class.object(), at, name, Release);
        Ok(name)
    }
}

/// The functions of the platform's C library come from the same source as the `libm` crate, so results are equal on
/// every host.
fn math(reg: &mut Registry) {
    type One = fn(f64) -> f64;
    let both: [(&'static str, One); 17] = [
        ("acos", libm::acos),
        ("asin", libm::asin),
        ("atan", libm::atan),
        ("cbrt", libm::cbrt),
        ("cos", libm::cos),
        ("cosh", libm::cosh),
        ("exp", libm::exp),
        ("expm1", libm::expm1),
        ("log", libm::log),
        ("log10", libm::log10),
        ("log1p", libm::log1p),
        ("sin", libm::sin),
        ("sinh", libm::sinh),
        ("sqrt", f64::sqrt),
        ("tan", libm::tan),
        ("tanh", libm::tanh),
        ("rint", f64::round_ties_even),
    ];
    for class in ["java/lang/Math", "java/lang/StrictMath"] {
        let mut c = reg.class(class);
        let is_strict = class == "java/lang/StrictMath";
        for (name, f) in both {
            let f = match name {
                "rint" if is_strict => continue,
                "sin" if is_strict => super::strict::sin,
                "cos" if is_strict => super::strict::cos,
                "cbrt" if is_strict => super::strict::cbrt,
                "log" if is_strict => super::strict::log,
                "log10" if is_strict => super::strict::log10,
                "log1p" if is_strict => super::strict::log1p,
                "sinh" if is_strict => super::strict::sinh,
                "cosh" if is_strict => super::strict::cosh,
                "tanh" if is_strict => super::strict::tanh,
                _ => f,
            };
            c.method(name, "(D)D", move |_: &Env, v: f64| f(v));
        }
        type OfTwo = fn(f64, f64) -> f64;
        let atan2: OfTwo = if is_strict { super::strict::atan2 } else { libm::atan2 };
        let pow: OfTwo = if is_strict { super::strict::pow } else { libm::pow };
        c.method("atan2", "(DD)D", move |_: &Env, a: f64, b: f64| atan2(a, b))
            .method(
                "hypot",
                "(DD)D",
                move |_: &Env, a: f64, b: f64| {
                    if is_strict { super::strict::hypot(a, b) } else { libm::hypot(a, b) }
                },
            )
            // `Math` has the function of the C library, for which 1 to the power of anything is 1.
            .method("pow", "(DD)D", move |_: &Env, a: f64, b: f64| pow(a, b))
            .method("IEEEremainder", "(DD)D", |_: &Env, a: f64, b: f64| libm::remquo(a, b).0);
    }
    reg.class("java/lang/Math").method("ceil", "(D)D", |_: &Env, v: f64| v.ceil()).method(
        "floor",
        "(D)D",
        |_: &Env, v: f64| v.floor(),
    );
}
