//! Helpers of the user interface that this device has in their smallest form: accessibility, text input and suggestions.

use bareapk_vm::{Env, Ref, Service, Thrown};

use super::Context;

/// No service for accessibility runs. `addClient` gives the state and the kinds of events that services want.
pub(super) fn accessibility(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let list = |_: &(), env: &Env| env.new_object("java/util/ArrayList", "()V", ());
    Service::new(context.class, "android/os/Binder", &[context.interface], ())
        .method("addClient", |_: &(), _: &Env| 0i64)
        .method("removeClient", |_: &(), _: &Env| true)
        .method("getEnabledAccessibilityServiceList", list)
        .method("getRecommendedTimeoutMillis", |_: &(), _: &Env| 0i64)
        // `AccessibilityWindowInfo.UNDEFINED_WINDOW_ID`.
        .method("addAccessibilityInteractionConnection", |_: &(), _: &Env| -1)
        .method("removeAccessibilityInteractionConnection", |_: &(), _: &Env| {})
        .method("getFocusStrokeWidth", |_: &(), _: &Env| 4)
        .method("getFocusColor", |_: &(), _: &Env| 0xbf39_b500_u32 as i32)
        .method("sendAccessibilityEvent", |_: &(), _: &Env| {})
        .build(env)
}

/// Text comes from the keyboard of the host, so there is no input method. Each focus change gets this answer.
pub(super) fn input_method(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let none = |_: &(), env: &Env| {
        env.static_field::<Ref>("com/android/internal/inputmethod/InputBindResult", "NO_IME")
    };
    let list = |_: &(), env: &Env| env.new_object("java/util/ArrayList", "()V", ());
    Service::new(context.class, "android/os/Binder", &[context.interface], ())
        .method("addClient", |_: &(), _: &Env| {})
        .method("startInputOrWindowGainedFocus", none)
        .method("showSoftInput", |_: &(), _: &Env| false)
        .method("hideSoftInput", |_: &(), _: &Env| false)
        .method("getInputMethodList", list)
        .method("getEnabledInputMethodList", list)
        .method("getEnabledInputMethodSubtypeList", list)
        .method("getInputMethodWindowVisibleHeight", |_: &(), _: &Env| 0)
        .method("isImeTraceEnabled", |_: &(), _: &Env| false)
        .method("reportPerceptibleAsync", |_: &(), _: &Env| {})
        .build(env)
}
