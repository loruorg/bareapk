//! Helpers of the user interface that this device has in their smallest form: accessibility, text input and suggestions.

use std::sync::Arc;

use bareapk_control::Event;
use bareapk_vm::{Env, Ref, Thrown};

use super::Context;
use crate::session::Session;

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

/// Text comes from the keyboard of the host, so there is no input method. Each focus change gets this answer.
pub(super) fn input_method(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type S = Arc<Session>;
    #[allow(clippy::too_many_arguments)] // The interface has them.
    fn start(
        session: &S,
        env: &Env,
        _reason: i32,
        _client: Ref,
        _window: Ref,
        _flags: i32,
        _mode: i32,
        _window_flags: i32,
        _editor: Ref,
        connection: Ref,
    ) -> Result<Ref, Thrown> {
        if session.options.window {
            let area = if connection.is_null() { None } else { crate::engine::editor_area(env)? };
            session.host.event(Event::Editor { area });
        }
        env.static_field::<Ref>("com/android/internal/inputmethod/InputBindResult", "NO_IME")
    }
    let list = |_: &S, env: &Env| env.new_object("java/util/ArrayList", "()V", ());
    context
        .service(context.session.clone())
        .method("addClient", |_: &S, _: &Env| {})
        .method("startInputOrWindowGainedFocus", start)
        .method("showSoftInput", |_: &S, _: &Env| false)
        .method("hideSoftInput", |_: &S, _: &Env| false)
        .method("getInputMethodList", list)
        .method("getEnabledInputMethodList", list)
        .method("getEnabledInputMethodSubtypeList", list)
        .method("getInputMethodWindowVisibleHeight", |_: &S, _: &Env| 0)
        // Nobody reads statistics about the keyboard. The app knows that this can be null.
        .method("getImeTrackerService", |_: &S, _: &Env| Ref::NULL)
        .method("isImeTraceEnabled", |_: &S, _: &Env| false)
        .method("reportPerceptibleAsync", |_: &S, _: &Env| {})
        .build(env)
}
