//! Suggestions for forms and kept passwords, which this device has in their smallest form.

use bareapk_vm::{Env, Ref, Thrown};

use super::Context;

/// No service fills in forms. The answers go to an `IResultReceiver`, for which the app waits up to five seconds. So each method
/// that has one must send something.
pub(super) fn autofill(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    /// `AutofillManager.RESULT_CODE_NOT_SERVICE`.
    const NOT_SERVICE: i32 = -1;
    fn answer(env: &Env, receiver: Ref, code: i32) -> Result<(), Thrown> {
        env.call(receiver, "send", "(ILandroid/os/Bundle;)V", (code, Ref::NULL))
    }
    /// `AutofillManager.STATE_*` and `RECEIVER_FLAG_*` that say no, and the null of each object.
    fn no(env: &Env, receiver: Ref) -> Result<(), Thrown> {
        answer(env, receiver, 0)
    }
    let start_session = |_: &(),
                         env: &Env,
                         _activity: Ref,
                         _client: Ref,
                         _view: Ref,
                         _place: Ref,
                         _value: Ref,
                         _user: i32,
                         _has_callback: bool,
                         _flags: i32,
                         _name: Ref,
                         _is_compat: bool,
                         to: Ref| no(env, to);
    context
        .service(())
        .method("setHasCallback", |_: &(), _: &Env| {})
        .method("addClient", |_: &(), env: &Env, _client: Ref, _name: Ref, _user: i32, to: Ref| no(env, to))
        .method("removeClient", |_: &(), _: &Env| {})
        .method("isServiceSupported", |_: &(), env: &Env, _user: i32, to: Ref| no(env, to))
        .method("isServiceEnabled", |_: &(), env: &Env, _user: i32, _package: Ref, to: Ref| no(env, to))
        .method("getAutofillServiceComponentName", |_: &(), env: &Env, to: Ref| no(env, to))
        .method("getUserData", |_: &(), env: &Env, to: Ref| no(env, to))
        .method("getUserDataId", |_: &(), env: &Env, to: Ref| no(env, to))
        .method("isFieldClassificationEnabled", |_: &(), env: &Env, to: Ref| no(env, to))
        .method("getAvailableFieldClassificationAlgorithms", |_: &(), env: &Env, to: Ref| no(env, to))
        .method("getDefaultFieldClassificationAlgorithm", |_: &(), env: &Env, to: Ref| no(env, to))
        .method("getFillEventHistory", |_: &(), env: &Env, to: Ref| no(env, to))
        .method("restoreSession", |_: &(), env: &Env, _id: i32, _activity: Ref, _client: Ref, to: Ref| {
            no(env, to)
        })
        .method("startSession", start_session)
        .method(
            "setAugmentedAutofillWhitelist",
            |_: &(), env: &Env, _packages: Ref, _activities: Ref, to: Ref| answer(env, to, NOT_SERVICE),
        )
        .build(env)
}

/// `CredentialManager` as on a phone where nothing keeps passwords or passkeys: each request ends with the answer that there
/// are none, after which an app shows its own form.
pub(super) fn credentials(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    fn refuse(env: &Env, to: Ref, kind: &str, why: &str) -> Result<Ref, Thrown> {
        let kind = env.new_string(&format!("android.credentials.{kind}"))?;
        env.call::<()>(
            to,
            "onError",
            "(Ljava/lang/String;Ljava/lang/String;)V",
            (kind, env.new_string(why)?),
        )?;
        // There is nothing to cancel.
        Ok(Ref::NULL)
    }
    let get = |_: &(), env: &Env, _request: Ref, to: Ref| {
        refuse(env, to, "GetCredentialException.TYPE_NO_CREDENTIAL", "No credentials available")
    };
    let create = |_: &(), env: &Env, _request: Ref, to: Ref| {
        let kind = "CreateCredentialException.TYPE_NO_CREATE_OPTIONS";
        refuse(env, to, kind, "No create options available.")
    };
    let clear = |_: &(), env: &Env, _request: Ref, to: Ref| {
        env.call::<()>(to, "onSuccess", "()V", ())?;
        Ok::<_, Thrown>(Ref::NULL)
    };
    context
        .service(())
        .method("isServiceEnabled", |_: &(), _: &Env| true)
        .method("isEnabledCredentialProviderService", |_: &(), _: &Env| false)
        .method("getCredentialProviderServices", |_: &(), env: &Env| {
            env.new_object("java/util/ArrayList", "()V", ())
        })
        .method("executeGetCredential", get)
        .method("executePrepareGetCredential", get)
        .method("executeCreateCredential", create)
        .method("clearCredentialState", clear)
        .build(env)
}
