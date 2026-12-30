//! Helpers of the user interface that this device has in their smallest form: text input and suggestions.

use bareapk_vm::{Env, Ref, Thrown};

use super::Context;

/// No service fills in forms. The answers go to an `IResultReceiver`, for which the app waits.
pub(super) fn autofill(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    /// `AutofillManager.STATE_*` and `RECEIVER_FLAG_*` that say no.
    fn no(env: &Env, receiver: Ref) -> Result<(), Thrown> {
        env.call(receiver, "send", "(ILandroid/os/Bundle;)V", (0, Ref::NULL))
    }
    context
        .service(())
        .method("setHasCallback", |_: &(), _: &Env| {})
        .method("addClient", |_: &(), env: &Env, _client: Ref, _name: Ref, _user: i32, to: Ref| no(env, to))
        .method("removeClient", |_: &(), _: &Env| {})
        .method("isServiceSupported", |_: &(), env: &Env, _user: i32, to: Ref| no(env, to))
        .method("isServiceEnabled", |_: &(), env: &Env, _user: i32, _package: Ref, to: Ref| no(env, to))
        .build(env)
}

/// Text comes from the keyboard of the host, so there is no input method. Each focus change gets this answer.
pub(super) fn input_method(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let none = |_: &(), env: &Env| {
        env.static_field::<Ref>("com/android/internal/inputmethod/InputBindResult", "NO_IME")
    };
    let list = |_: &(), env: &Env| env.new_object("java/util/ArrayList", "()V", ());
    context
        .service(())
        .method("addClient", |_: &(), _: &Env| {})
        .method("startInputOrWindowGainedFocus", none)
        .method("showSoftInput", |_: &(), _: &Env| false)
        .method("hideSoftInput", |_: &(), _: &Env| false)
        .method("getInputMethodList", list)
        .method("getEnabledInputMethodList", list)
        .method("getEnabledInputMethodSubtypeList", list)
        .method("getInputMethodWindowVisibleHeight", |_: &(), _: &Env| 0)
        // Nobody reads statistics about the keyboard. The app knows that this can be null.
        .method("getImeTrackerService", |_: &(), _: &Env| Ref::NULL)
        .method("isImeTraceEnabled", |_: &(), _: &Env| false)
        .method("reportPerceptibleAsync", |_: &(), _: &Env| {})
        .build(env)
}
