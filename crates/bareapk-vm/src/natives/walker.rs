//! `java.lang.StackWalker`, and the traces that a debugger shows with the locks.

use crate::class::{Class, Method};
use crate::interp::handles::Shape;
use crate::object::Ref;
use crate::{Env, Registry, Thrown};

/// The bit in the mode of a walker that only wants classes.
const ONLY_CLASSES: i64 = 2;

type Types = (Vec<&'static Class>, &'static Class);

fn types(env: &Env, method: &'static Method) -> Result<Types, Thrown> {
    let class = method.class_static();
    let (params, result) = method.types();
    let params = params.iter().map(|p| env.type_class(class, p)).collect::<Result<_, _>>()?;
    Ok((params, env.type_class(class, result)?))
}

/// Fills a part of the buffer with the frames from `level` on, and tells where the part ends.
fn fetch(
    env: &Env,
    mode: i64,
    anchor: Ref,
    level: i32,
    count: i32,
    start: i32,
    buffer: Ref,
) -> Result<i32, Thrown> {
    let frames = env.frames_of(anchor);
    let slots = env.elements::<Ref>(buffer)?;
    let mut at = start.max(0) as usize;
    for (method, pc) in frames.iter().skip(level.max(0) as usize).take(count.max(0) as usize) {
        if at >= slots.len() {
            break;
        }
        let class = method.class_static();
        if mode & ONLY_CLASSES != 0 {
            slots.set(at, class.object());
            at += 1;
            continue;
        }
        let frame = slots.get(at);
        let (params, result) = types(env, method)?;
        env.set_field(frame, "declaringClass", class.object())?;
        env.set_field(frame, "methodType", env.method_type(&Shape { params, result })?)?;
        env.set_field(frame, "methodName", env.intern_literal(method.name_bytes())?)?;
        let file = class.source_file().map_or(Ok(Ref::NULL), |f| env.new_string(&f))?;
        env.set_field(frame, "fileName", file)?;
        let line = if method.is_native() { -2 } else { method.line(*pc).map_or(-1, |l| l as i32) };
        env.set_field(frame, "lineNumber", line)?;
        env.set_field(frame, "bci", *pc as i32)?;
        at += 1;
    }
    Ok(at as i32)
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("java/lang/StackStreamFactory")
        .method("nativeGetStackAnchor", "()Ljava/lang/Object;", |env: &Env| env.capture(env.frames().skip(1)))
        .method("nativeFetchStackFrameInfo", "(JLjava/lang/Object;III[Ljava/lang/Object;)I", fetch);
    reg.class("dalvik/system/VMStack").method(
        "getAnnotatedThreadStackTrace",
        "(Ljava/lang/Thread;)[Ldalvik/system/AnnotatedStackTraceElement;",
        |env: &Env, thread: Ref| {
            let class = env.find_class("dalvik/system/AnnotatedStackTraceElement")?;
            let elements = env.stack_trace_elements(&env.stack_of(thread))?;
            let list = env.ref_vec();
            for e in env.elements::<Ref>(elements)?.to_vec() {
                // The monitors of a frame are not known, and the class allows that they are missing.
                let one = env.alloc_object(class)?;
                env.set_field(one, "stackTraceElement", e)?;
                list.push(one);
            }
            list.to_array(class)
        },
    );
}
