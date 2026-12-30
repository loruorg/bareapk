//! `android.animation.PropertyValuesHolder`: calls of setters by a number in place of reflection.

use std::sync::Arc;

use bareapk_vm::{Env, JavaType, MethodId, Ref, Registry, Thrown};
use parking_lot::RwLock;

/// Methods never end, so a number stays good for the life of the runtime. 0 is none.
#[derive(Default)]
struct Methods(RwLock<Vec<MethodId>>);

fn methods(env: &Env) -> Arc<Methods> {
    env.vm().extension::<Methods>()
}

/// The number of a setter, or 0. The Java side then tries reflection, so a missing method is no exception here.
fn number(env: &Env, class: Ref, name: &str, descriptor: &str) -> i64 {
    let Some(class) = class.non_null() else { return 0 };
    let found = match env.method(env.class_from_object(class), name, descriptor) {
        Ok(m) => env.method_id(m),
        Err(thrown) => {
            env.catch(thrown);
            return 0;
        }
    };
    let all = methods(env);
    let mut all = all.0.write();
    let at = all.iter().position(|m| *m == found).unwrap_or_else(|| {
        all.push(found);
        all.len() - 1
    });
    at as i64 + 1
}

fn method(env: &Env, number: i64) -> Result<MethodId, Thrown> {
    let at = usize::try_from(number - 1).ok();
    let found = at.and_then(|at| methods(env).0.read().get(at).copied());
    found.ok_or_else(|| env.throw_argument("the setter of the animation is unknown"))
}

fn get_int(env: &Env, class: Ref, name: String) -> i64 {
    number(env, class, &name, "(I)V")
}

fn get_float(env: &Env, class: Ref, name: String) -> i64 {
    number(env, class, &name, "(F)V")
}

fn get_ints(env: &Env, class: Ref, name: String, count: i32) -> i64 {
    number(env, class, &name, &format!("({})V", "I".repeat(count.clamp(0, 255) as usize)))
}

fn get_floats(env: &Env, class: Ref, name: String, count: i32) -> i64 {
    number(env, class, &name, &format!("({})V", "F".repeat(count.clamp(0, 255) as usize)))
}

/// Calls a setter that takes numbers of one type. An exception in it is thrown to the code that runs the animation.
fn call<T: JavaType>(env: &Env, target: Ref, number: i64, values: &[T]) -> Result<(), Thrown> {
    let method = method(env, number)?;
    env.invoke(env.method_of(method), target, values)
}

/// Calls a setter with as many arguments as the array has elements.
fn call_all<T: JavaType + Default>(env: &Env, target: Ref, number: i64, values: Ref) -> Result<(), Thrown> {
    let from = env.elements::<T>(values)?;
    let mut all = vec![T::default(); from.len()];
    from.read(0, &mut all);
    call(env, target, number, &all)
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/animation/PropertyValuesHolder")
        .method("nGetIntMethod", "(Ljava/lang/Class;Ljava/lang/String;)J", get_int)
        .method("nGetFloatMethod", "(Ljava/lang/Class;Ljava/lang/String;)J", get_float)
        .method("nGetMultipleIntMethod", "(Ljava/lang/Class;Ljava/lang/String;I)J", get_ints)
        .method("nGetMultipleFloatMethod", "(Ljava/lang/Class;Ljava/lang/String;I)J", get_floats)
        .method("nCallIntMethod", "(Ljava/lang/Object;JI)V", |env: &Env, t: Ref, m: i64, a: i32| {
            call(env, t, m, &[a])
        })
        .method(
            "nCallTwoIntMethod",
            "(Ljava/lang/Object;JII)V",
            |env: &Env, t: Ref, m: i64, a: i32, b: i32| call(env, t, m, &[a, b]),
        )
        .method(
            "nCallFourIntMethod",
            "(Ljava/lang/Object;JIIII)V",
            |env: &Env, t: Ref, m: i64, a: i32, b: i32, c: i32, d: i32| call(env, t, m, &[a, b, c, d]),
        )
        .method("nCallMultipleIntMethod", "(Ljava/lang/Object;J[I)V", call_all::<i32>)
        .method("nCallFloatMethod", "(Ljava/lang/Object;JF)V", |env: &Env, t: Ref, m: i64, a: f32| {
            call(env, t, m, &[a])
        })
        .method(
            "nCallTwoFloatMethod",
            "(Ljava/lang/Object;JFF)V",
            |env: &Env, t: Ref, m: i64, a: f32, b: f32| call(env, t, m, &[a, b]),
        )
        .method(
            "nCallFourFloatMethod",
            "(Ljava/lang/Object;JFFFF)V",
            |env: &Env, t: Ref, m: i64, a: f32, b: f32, c: f32, d: f32| call(env, t, m, &[a, b, c, d]),
        )
        .method("nCallMultipleFloatMethod", "(Ljava/lang/Object;J[F)V", call_all::<f32>);
}
