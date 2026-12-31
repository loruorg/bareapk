//! `Unsafe` in both packages: memory of objects by offset, and memory of the host by address.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering, Ordering::*, fence};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::class::flag;
use crate::mem::space::COUNT_SIZE;
use crate::object::{JavaType, Ref, array_data, shift_of};
use crate::{Env, Registry, Thrown};

/// The address for an object and an offset. Without an object the offset is an address.
#[inline(always)]
pub(super) fn place(env: &Env, o: Ref, offset: i64) -> *mut u8 {
    if o.is_null() { offset as usize as *mut u8 } else { env.at(o.offset()).wrapping_offset(offset as isize) }
}

// The accesses below do what Java code asks for, without a check, as on a phone. A wrong offset is a fault of that code.

fn get<T: JavaType>(env: &Env, _: Ref, o: Ref, at: i64) -> T {
    // SAFETY: see above.
    unsafe { T::load(place(env, o, at), Relaxed) }
}
/// `Class.methods` is the address of the number of methods, with the methods behind it. Apps that look for hidden methods read
/// it. The field itself has nothing, because the address differs between sessions.
fn get_long(env: &Env, this: Ref, o: Ref, at: i64) -> i64 {
    if at == i64::from(env.vm().known().class_methods) && !o.is_null() {
        let class = env.class_of(o);
        if class.flags & flag::CLASS != 0 {
            let first = env.class_static(o).declared_methods().first();
            return first.map_or(0, |m| std::ptr::from_ref(m).addr() as i64 - COUNT_SIZE as i64);
        }
    }
    get(env, this, o, at)
}
fn put_as<T: JavaType>(env: &Env, o: Ref, at: i64, v: T, order: Ordering) {
    // SAFETY: see above.
    unsafe { T::store(place(env, o, at), v, order) }
    if T::LETTER == b'L' {
        env.note_refs(o);
    }
}
fn put<T: JavaType>(env: &Env, _: Ref, o: Ref, at: i64, v: T) {
    put_as(env, o, at, v, Relaxed);
}
fn get_volatile<T: JavaType>(env: &Env, _: Ref, o: Ref, at: i64) -> T {
    // SAFETY: see above.
    unsafe { T::load(place(env, o, at), SeqCst) }
}
fn put_volatile<T: JavaType>(env: &Env, _: Ref, o: Ref, at: i64, v: T) {
    put_as(env, o, at, v, SeqCst);
}
fn put_ordered<T: JavaType>(env: &Env, _: Ref, o: Ref, at: i64, v: T) {
    put_as(env, o, at, v, Release);
}
/// Addresses of the host need no alignment.
fn peek<T: Copy>(_: &Env, _: Ref, at: i64) -> T {
    // SAFETY: see above.
    unsafe { (at as usize as *const T).read_unaligned() }
}
fn poke<T>(_: &Env, _: Ref, at: i64, v: T) {
    // SAFETY: see above.
    unsafe { (at as usize as *mut T).write_unaligned(v) }
}

pub(crate) fn cas32(p: *mut u8, old: u32, new: u32) -> bool {
    // SAFETY: see above.
    unsafe { AtomicU32::from_ptr(p.cast()) }.compare_exchange(old, new, SeqCst, SeqCst).is_ok()
}
fn cas64(p: *mut u8, old: u64, new: u64) -> bool {
    // SAFETY: see above.
    unsafe { AtomicU64::from_ptr(p.cast()) }.compare_exchange(old, new, SeqCst, SeqCst).is_ok()
}
fn cas_int(env: &Env, _: Ref, o: Ref, at: i64, old: i32, new: i32) -> bool {
    cas32(place(env, o, at), old as u32, new as u32)
}
fn cas_long(env: &Env, _: Ref, o: Ref, at: i64, old: i64, new: i64) -> bool {
    cas64(place(env, o, at), old as u64, new as u64)
}
fn cas_ref(env: &Env, _: Ref, o: Ref, at: i64, old: Ref, new: Ref) -> bool {
    let done = cas32(place(env, o, at), old.offset(), new.offset());
    env.note_refs(o);
    done
}
fn add_int(env: &Env, _: Ref, o: Ref, at: i64, by: i32) -> i32 {
    // SAFETY: see above.
    unsafe { AtomicU32::from_ptr(place(env, o, at).cast()) }.fetch_add(by as u32, SeqCst) as i32
}
fn add_long(env: &Env, _: Ref, o: Ref, at: i64, by: i64) -> i64 {
    // SAFETY: see above.
    unsafe { AtomicU64::from_ptr(place(env, o, at).cast()) }.fetch_add(by as u64, SeqCst) as i64
}
fn swap_int(env: &Env, _: Ref, o: Ref, at: i64, v: i32) -> i32 {
    // SAFETY: see above.
    unsafe { AtomicU32::from_ptr(place(env, o, at).cast()) }.swap(v as u32, SeqCst) as i32
}
fn swap_long(env: &Env, _: Ref, o: Ref, at: i64, v: i64) -> i64 {
    // SAFETY: see above.
    unsafe { AtomicU64::from_ptr(place(env, o, at).cast()) }.swap(v as u64, SeqCst) as i64
}
fn swap_ref(env: &Env, _: Ref, o: Ref, at: i64, v: Ref) -> Ref {
    // SAFETY: see above.
    let old = unsafe { AtomicU32::from_ptr(place(env, o, at).cast()) }.swap(v.offset(), SeqCst);
    env.note_refs(o);
    Ref::from_offset(old)
}

pub(super) fn register(reg: &mut Registry) {
    for (class, object) in [("sun/misc/Unsafe", "Object"), ("jdk/internal/misc/Unsafe", "Reference")] {
        let mut c = reg.class(class);
        macro_rules! typed {
            ($($name:literal $letter:literal $t:ty;)*) => {$(
                c.method(concat!("get", $name), concat!("(Ljava/lang/Object;J)", $letter), get::<$t>)
                    .method(concat!("put", $name), concat!("(Ljava/lang/Object;J", $letter, ")V"), put::<$t>);
            )*};
        }
        macro_rules! raw {
            ($($name:literal $letter:literal $t:ty;)*) => {$(
                c.method(concat!("get", $name), concat!("(J)", $letter), peek::<$t>)
                    .method(concat!("put", $name), concat!("(J", $letter, ")V"), poke::<$t>);
            )*};
        }
        typed! {
            "Boolean" "Z" bool; "Byte" "B" i8; "Char" "C" u16; "Short" "S" i16; "Int" "I" i32; "Long" "J" i64;
            "Float" "F" f32; "Double" "D" f64;
        }
        raw! { "Byte" "B" i8; "Char" "C" u16; "Short" "S" i16; "Int" "I" i32; "Long" "J" i64; "Float" "F" f32; "Double" "D" f64; }
        // The last one counts, so this takes the place of the one above.
        c.method("getLong", "(Ljava/lang/Object;J)J", get_long);
        let (g, p, gv, pv) = if object == "Object" {
            ("getObject", "putObject", "getObjectVolatile", "putObjectVolatile")
        } else {
            ("getReference", "putReference", "getReferenceVolatile", "putReferenceVolatile")
        };
        c.method(g, "(Ljava/lang/Object;J)Ljava/lang/Object;", get::<Ref>)
            .method(p, "(Ljava/lang/Object;JLjava/lang/Object;)V", put::<Ref>)
            .method(gv, "(Ljava/lang/Object;J)Ljava/lang/Object;", get_volatile::<Ref>)
            .method(pv, "(Ljava/lang/Object;JLjava/lang/Object;)V", put_volatile::<Ref>)
            .method("getIntVolatile", "(Ljava/lang/Object;J)I", get_volatile::<i32>)
            .method("putIntVolatile", "(Ljava/lang/Object;JI)V", put_volatile::<i32>)
            .method("getLongVolatile", "(Ljava/lang/Object;J)J", get_volatile::<i64>)
            .method("putLongVolatile", "(Ljava/lang/Object;JJ)V", put_volatile::<i64>)
            .method("putOrderedInt", "(Ljava/lang/Object;JI)V", put_ordered::<i32>)
            .method("putOrderedLong", "(Ljava/lang/Object;JJ)V", put_ordered::<i64>)
            .method("putOrderedObject", "(Ljava/lang/Object;JLjava/lang/Object;)V", put_ordered::<Ref>)
            .method("compareAndSwapInt", "(Ljava/lang/Object;JII)Z", cas_int)
            .method("compareAndSwapLong", "(Ljava/lang/Object;JJJ)Z", cas_long)
            .method(
                "compareAndSwapObject",
                "(Ljava/lang/Object;JLjava/lang/Object;Ljava/lang/Object;)Z",
                cas_ref,
            )
            // Java code for these is a loop around the ones above.
            .replace("getAndAddInt", "(Ljava/lang/Object;JI)I", add_int)
            .replace("getAndAddLong", "(Ljava/lang/Object;JJ)J", add_long)
            .replace("getAndSetInt", "(Ljava/lang/Object;JI)I", swap_int)
            .replace("getAndSetLong", "(Ljava/lang/Object;JJ)J", swap_long)
            .method("getArrayBaseOffsetForComponentType", "(Ljava/lang/Class;)I", |env: &Env, class: Ref| {
                array_data(shift(env, class)) as i32
            })
            .method("getArrayIndexScaleForComponentType", "(Ljava/lang/Class;)I", |env: &Env, class: Ref| {
                1i32 << shift(env, class)
            })
            .method("addressSize", "()I", |_: &Env, _: Ref| 8)
            .method("pageSize", "()I", |_: &Env, _: Ref| 4096)
            .method(
                "allocateInstance",
                "(Ljava/lang/Class;)Ljava/lang/Object;",
                |env: &Env, _: Ref, class: Ref| env.alloc_object(env.class_static(class)),
            )
            .method("allocateMemory", "(J)J", |env: &Env, _: Ref, size: i64| {
                env.vm().host_memory.alloc(size.max(1) as usize) as i64
            })
            .method("freeMemory", "(J)V", |env: &Env, _: Ref, p: i64| env.vm().host_memory.free(p as usize))
            .method("setMemory", "(JJB)V", |_: &Env, _: Ref, p: i64, size: i64, v: i8| {
                // SAFETY: see above.
                unsafe { std::ptr::write_bytes(p as usize as *mut u8, v as u8, size as usize) }
            })
            .method("fullFence", "()V", |_: &Env, _: Ref| fence(SeqCst))
            .method("loadFence", "()V", |_: &Env, _: Ref| fence(Acquire))
            .method("storeFence", "()V", |_: &Env, _: Ref| fence(Release))
            .method("park", "(ZJ)V", park)
            .method("unpark", "(Ljava/lang/Object;)V", |env: &Env, _: Ref, thread: Ref| {
                let Some(thread) = thread.non_null() else { return Ok(()) };
                match env.shared_of(thread) {
                    Some(t) => t.unpark(),
                    None => env.set_field(thread, super::threads::EARLY_PERMIT, true)?,
                }
                Ok(())
            });
    }
    reg.class("sun/misc/Unsafe")
        .replace("getAndSetObject", "(Ljava/lang/Object;JLjava/lang/Object;)Ljava/lang/Object;", swap_ref)
        .method("copyMemory", "(JJJ)V", |_: &Env, _: Ref, from: i64, to: i64, n: i64| {
            // SAFETY: see above.
            unsafe { std::ptr::copy(from as usize as *const u8, to as usize as *mut u8, n as usize) }
        })
        .method(
            "copyMemoryToPrimitiveArray",
            "(JLjava/lang/Object;JJ)V",
            |env: &Env, _: Ref, from: i64, to: Ref, at: i64, n: i64| {
                // SAFETY: see above.
                unsafe { std::ptr::copy(from as usize as *const u8, place(env, to, at), n as usize) }
            },
        )
        .method(
            "copyMemoryFromPrimitiveArray",
            "(Ljava/lang/Object;JJJ)V",
            |env: &Env, _: Ref, from: Ref, at: i64, to: i64, n: i64| {
                // SAFETY: see above.
                unsafe { std::ptr::copy(place(env, from, at), to as usize as *mut u8, n as usize) }
            },
        );
    reg.class("jdk/internal/misc/Unsafe")
        .method("compareAndSetInt", "(Ljava/lang/Object;JII)Z", cas_int)
        .method("compareAndSetLong", "(Ljava/lang/Object;JJJ)Z", cas_long)
        .method(
            "compareAndSetReference",
            "(Ljava/lang/Object;JLjava/lang/Object;Ljava/lang/Object;)Z",
            cas_ref,
        )
        .method(
            "copyMemory0",
            "(Ljava/lang/Object;JLjava/lang/Object;JJ)V",
            |env: &Env, _: Ref, a: Ref, from: i64, b: Ref, to: i64, n: i64| {
                // SAFETY: see above.
                unsafe { std::ptr::copy(place(env, a, from), place(env, b, to), n as usize) }
            },
        );
    reg.class("java/util/concurrent/atomic/AtomicLong").method("VMSupportsCS8", "()Z", |_: &Env| true);
}

fn shift(env: &Env, class: Ref) -> u32 {
    let class = env.class_static(class);
    if class.is_primitive() { shift_of(class.letter) } else { 2 }
}

fn park(env: &Env, _: Ref, absolute: bool, time: i64) -> Result<(), Thrown> {
    if time < 0 || absolute && time == 0 {
        return Ok(());
    }
    let until = if absolute {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        let left = Duration::from_millis(time as u64).saturating_sub(now);
        if left.is_zero() {
            return Ok(());
        }
        Instant::now().checked_add(left)
    } else if time == 0 {
        None
    } else {
        Instant::now().checked_add(Duration::from_nanos(time as u64))
    };
    env.park(until);
    Ok(())
}
