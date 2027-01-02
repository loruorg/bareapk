//! `IAuthService`: what an app hears that asks who sits in front of the device. There is no sensor for fingers or faces. A
//! phone that names one has it without any finger or face in it. With a PIN a person can answer, if the app allows that.

use std::sync::atomic::{AtomicI64, Ordering::Relaxed};

use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::Mutex;

use super::Context;
use super::given::Given;
use super::lock::lock;
use crate::java;
use crate::phone::features;
use crate::session::session;

/// `BiometricManager.Authenticators.DEVICE_CREDENTIAL`.
const DEVICE_CREDENTIAL: i32 = 0x8000;
/// Answers of `BiometricManager.canAuthenticate`.
const SUCCESS: i32 = 0;
const NONE_ENROLLED: i32 = 11;
const NO_HARDWARE: i32 = 12;
/// Errors of `BiometricPrompt`.
const CANCELED: i32 = 5;
const USER_CANCELED: i32 = 10;
const NO_DEVICE_CREDENTIAL: i32 = 14;
/// `BiometricAuthenticator.TYPE_CREDENTIAL`, and `TYPE_NONE`, which stands for all kinds.
const CREDENTIAL: i32 = 1;
const NONE: i32 = 0;
/// `BiometricPrompt.AUTHENTICATION_RESULT_TYPE_DEVICE_CREDENTIAL`.
const BY_CREDENTIAL: i32 = 1;

/// A question of an app that a person has not answered yet. Its screen can have another process, and knows only the number.
struct Ask {
    number: i64,
    /// `IBiometricServiceReceiver`.
    receiver: Given,
    /// The operation of a key that waits for the answer, or 0.
    operation: i64,
    title: Option<String>,
    text: String,
}

#[derive(Default)]
struct Asks {
    last: AtomicI64,
    open: Mutex<Vec<Ask>>,
}

/// The title and the text of a question, while it is open.
pub(crate) fn words(env: &Env, number: i64) -> Option<(Option<String>, String)> {
    let asks = env.vm().extension::<Asks>();
    let open = asks.open.lock();
    open.iter().find(|ask| ask.number == number).map(|ask| (ask.title.clone(), ask.text.clone()))
}

fn fail(env: &Env, receiver: Ref, kind: i32, error: i32) -> Result<(), Thrown> {
    env.call(receiver, "onError", "(III)V", (kind, error, 0))
}

/// How a question ends.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum End {
    Proved,
    /// The person does not want to.
    Left,
    /// The app does not want to know any more.
    Canceled,
}

/// Tells the app how its question has ended. Only the first end counts.
pub(crate) fn end(env: &Env, number: i64, end: End) -> Result<(), Thrown> {
    let ask = {
        let asks = env.vm().extension::<Asks>();
        let mut open = asks.open.lock();
        let Some(at) = open.iter().position(|ask| ask.number == number) else { return Ok(()) };
        open.remove(at)
    };
    ask.receiver.tell(env, |receiver| match end {
        End::Proved => {
            if ask.operation != 0 {
                lock(env).allow(ask.operation);
            }
            env.call(receiver, "onAuthenticationSucceeded", "(I)V", (BY_CREDENTIAL,))
        }
        End::Left => fail(env, receiver, CREDENTIAL, USER_CANCELED),
        End::Canceled => fail(env, receiver, CREDENTIAL, CANCELED),
    })
}

/// If the phone has a sensor for fingers or faces. Nobody has shown it any, so it proves nothing.
fn has_sensor(env: &Env) -> bool {
    let phone = session(env).device.phone();
    [features::FINGERPRINT, features::FACE].iter().any(|name| features::names(&phone, name))
}

/// What an app hears that wants one of these proofs.
fn answer(env: &Env, authenticators: i32) -> i32 {
    match authenticators & DEVICE_CREDENTIAL != 0 {
        true if lock(env).is_set() => SUCCESS,
        true => NONE_ENROLLED,
        false if has_sensor(env) => NONE_ENROLLED,
        false => NO_HARDWARE,
    }
}

fn authenticate(env: &Env, operation: i64, receiver: Ref, prompt: Ref) -> Result<i64, Thrown> {
    let text = |name: &str| -> Result<Option<String>, Thrown> {
        let text: Ref = env.call(prompt, name, "()Ljava/lang/CharSequence;", ())?;
        Ok(java::string(env, text)?.filter(|text| !text.trim().is_empty()))
    };
    let mut wanted: i32 = env.call(prompt, "getAuthenticators", "()I", ())?;
    if env.call(prompt, "isDeviceCredentialAllowed", "()Z", ())? {
        // The older way to say the same.
        wanted |= DEVICE_CREDENTIAL;
    }
    match answer(env, wanted) {
        SUCCESS => {}
        NONE_ENROLLED if wanted & DEVICE_CREDENTIAL != 0 => {
            return fail(env, receiver, CREDENTIAL, NO_DEVICE_CREDENTIAL).map(|()| 0);
        }
        error => return fail(env, receiver, NONE, error).map(|()| 0),
    }
    let asks = env.vm().extension::<Asks>();
    let number = asks.last.fetch_add(1, Relaxed) + 1;
    let lines = [text("getSubtitle")?, text("getDescription")?];
    let ask = Ask {
        number,
        receiver: Given::new(env, receiver),
        operation,
        title: text("getTitle")?,
        text: lines.into_iter().flatten().collect::<Vec<_>>().join("\n"),
    };
    let receiver = ask.receiver.clone();
    asks.open.lock().push(ask);
    // Nobody waits for the answer when the process of the question has ended.
    receiver.when_gone(env, move |env| {
        env.ignore(cancel(env, number));
    })?;
    crate::system::ask_for_pin(env, number)?;
    Ok(number)
}

fn cancel(env: &Env, number: i64) -> Result<(), Thrown> {
    end(env, number, End::Canceled)?;
    crate::system::close_pin(&session(env), number);
    Ok(())
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    context
        .service(())
        .method("canAuthenticate", |_: &(), env: &Env, _package: Ref, _user: i32, wanted: i32| {
            answer(env, wanted)
        })
        .method(
            "authenticate",
            |_: &(),
             env: &Env,
             _token: Ref,
             operation: i64,
             _user: i32,
             receiver: Ref,
             _: Ref,
             prompt: Ref| { authenticate(env, operation, receiver, prompt) },
        )
        .method("cancelAuthentication", |_: &(), env: &Env, _token: Ref, _package: Ref, number: i64| {
            cancel(env, number)
        })
        .method("hasEnrolledBiometrics", |_: &(), _: &Env| false)
        .method("getAuthenticatorIds", |_: &(), env: &Env| env.new_array::<i64>(0))
        .build(env)
}

/// `IGateKeeperService`: the platform asks it for the number of the person before it makes a key that needs one.
pub(super) fn gate_keeper(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    context
        .service(())
        .method("getSecureUserId", |_: &(), env: &Env, _user: i32| lock(env).person())
        .build(env)
}
