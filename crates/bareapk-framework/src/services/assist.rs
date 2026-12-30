//! Helpers of the user interface that this device has in their smallest form: accessibility, text input and suggestions.

use bareapk_vm::{Env, Ref, Thrown};

use super::Context;

/// No service for accessibility runs. `addClient` gives the state and the kinds of events that services want.
pub(super) fn accessibility(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let list = |_: &(), env: &Env| env.new_object("java/util/ArrayList", "()V", ());
    context
        .service(())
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
