//! `java.lang.invoke`: the methods whose types depend on the call. Bytecode reaches them by an instruction of its own.

use crate::object::Ref;
use crate::registry::NativeCode;
use crate::{Env, Registry};

pub(super) fn register(reg: &mut Registry) {
    let any = "([Ljava/lang/Object;)Ljava/lang/Object;";
    // Reflection can find these methods, and calling them that way is an error.
    let refuse = || {
        NativeCode::raw(|env, method, _| {
            let text = format!("{} cannot be invoked with reflection", method.name());
            Err(env.throw("java/lang/UnsupportedOperationException", &text))
        })
    };
    reg.class("java/lang/invoke/MethodHandle")
        .raw("invoke", any, refuse())
        .raw("invokeExact", any, refuse())
        .method(
            "invokeExactWithFrame",
            "(Ldalvik/system/EmulatedStackFrame;)V",
            |env: &Env, handle: Ref, frame: Ref| env.invoke_with_frame(handle, frame),
        );
    reg.class("java/lang/invoke/MethodHandleImpl").method(
        "getMemberInternal",
        "()Ljava/lang/reflect/Member;",
        |env: &Env, handle: Ref| env.handle_member(handle),
    );
    let mut c = reg.class("java/lang/invoke/VarHandle");
    for name in [
        "compareAndExchange",
        "compareAndExchangeAcquire",
        "compareAndExchangeRelease",
        "get",
        "getAcquire",
        "getAndAdd",
        "getAndAddAcquire",
        "getAndAddRelease",
        "getAndBitwiseAnd",
        "getAndBitwiseAndAcquire",
        "getAndBitwiseAndRelease",
        "getAndBitwiseOr",
        "getAndBitwiseOrAcquire",
        "getAndBitwiseOrRelease",
        "getAndBitwiseXor",
        "getAndBitwiseXorAcquire",
        "getAndBitwiseXorRelease",
        "getAndSet",
        "getAndSetAcquire",
        "getAndSetRelease",
        "getOpaque",
        "getVolatile",
    ] {
        c.raw(name, any, refuse());
    }
    for name in ["set", "setOpaque", "setRelease", "setVolatile"] {
        c.raw(name, "([Ljava/lang/Object;)V", refuse());
    }
    for name in [
        "compareAndSet",
        "weakCompareAndSet",
        "weakCompareAndSetAcquire",
        "weakCompareAndSetPlain",
        "weakCompareAndSetRelease",
    ] {
        c.raw(name, "([Ljava/lang/Object;)Z", refuse());
    }
}
