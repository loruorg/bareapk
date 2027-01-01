//! Pending intents: intents that another part of the device sends later in the name of the app.

use std::sync::{Arc, OnceLock};

use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::broadcasts::{Options, Outcome, broadcasts};
use super::services::services;
use super::stack::StartOptions;
use crate::java;
use crate::services::given::{Given, binder_of};
use crate::session::app_user;

const INTERFACE: &str = "android.content.IIntentSender";

/// `ActivityManager.INTENT_SENDER_*`.
const BROADCAST: i32 = 1;
const ACTIVITY: i32 = 2;
const ACTIVITY_RESULT: i32 = 3;
const SERVICE: i32 = 4;
const FOREGROUND_SERVICE: i32 = 5;
/// `PendingIntent.FLAG_*`.
const UPDATE_CURRENT: i32 = 1 << 27;
const CANCEL_CURRENT: i32 = 1 << 28;
const NO_CREATE: i32 = 1 << 29;
const ONE_SHOT: i32 = 1 << 30;
const MUTABLE: i32 = 1 << 25;
const ALLOW_UNSAFE_IMPLICIT_INTENT: i32 = 1 << 24;
/// Since Android 14 others may only change an intent that says who gets it.
const NO_MUTABLE_IMPLICIT: i64 = 236_704_164;
const IMMUTABLE: i32 = 1 << 26;
/// `Intent.FLAG_ACTIVITY_NEW_TASK`.
const NEW_TASK: i32 = 0x1000_0000;
/// `ActivityManager.START_CANCELED`.
const CANCELED: i32 = -96;

/// What a pending intent does.
#[derive(Clone)]
struct Sender {
    /// `IIntentSender`.
    object: Arc<Global>,
    kind: i32,
    request: i32,
    /// The activity that gets a result, and which part of it.
    to: Arc<Global>,
    who: Option<String>,
    intents: Vec<Arc<Global>>,
    types: Vec<Option<String>>,
    flags: i32,
    /// `IResultReceiver`s that hear when nobody can send it any more.
    ends: Vec<Given>,
}

#[derive(Default)]
struct Slot(OnceLock<Arc<Senders>>);

#[derive(Default)]
pub(crate) struct Senders {
    list: Mutex<Vec<Sender>>,
}

pub(crate) fn senders(env: &Env) -> Arc<Senders> {
    env.vm().extension::<Slot>().0.get_or_init(Arc::default).clone()
}

/// How a pending intent is sent.
pub(crate) struct Sending {
    pub code: i32,
    /// An intent that adds to the one of the maker.
    pub extra: Ref,
    pub mime: Option<String>,
    /// `IIntentReceiver` that hears when it is done, or null.
    pub finished: Ref,
    /// Which flags of the intent change, and their values.
    pub flags: (i32, i32),
    /// Who gets the result of an activity.
    pub options: StartOptions,
}

/// What a caller asks for in `getIntentSender`.
pub(crate) struct Wanted {
    pub kind: i32,
    pub to: Ref,
    pub who: Option<String>,
    pub request: i32,
    pub intents: Ref,
    pub types: Ref,
    pub flags: i32,
}

impl Wanted {
    /// One use of an activity, for a sender that nobody changes.
    pub fn of_activity(intents: Ref) -> Self {
        let flags = ONE_SHOT | IMMUTABLE;
        Self { kind: ACTIVITY, to: Ref::NULL, who: None, request: 1, intents, types: Ref::NULL, flags }
    }
}

/// Each binder is a different pending intent for the Java side.
fn new_object(env: &Env) -> Result<Ref, Thrown> {
    let binder = env.new_object("android/os/Binder", "()V", ())?;
    let object =
        env.new_object("android/content/IIntentSender$Stub$Proxy", "(Landroid/os/IBinder;)V", (binder,))?;
    let text = "(Landroid/os/IInterface;Ljava/lang/String;)V";
    env.call::<()>(binder, "attachInterface", text, (object, env.new_string(INTERFACE)?))?;
    Ok(object)
}

/// Refuses an intent that everybody can change and that names nobody.
fn check_open(env: &Env, wanted: &Wanted, intent: Ref) -> Result<(), Thrown> {
    let is_open = wanted.flags & (MUTABLE | ALLOW_UNSAFE_IMPLICIT_INTENT) == MUTABLE
        && wanted.kind != ACTIVITY_RESULT
        && env.field::<Ref>(intent, "mComponent")?.is_null()
        && java::text_field(env, intent, "mPackage")?.is_none();
    let session = crate::session::session(env);
    if !is_open || !session.has_change(NO_MUTABLE_IMPLICIT, 34) {
        return Ok(());
    }
    let text = format!(
        "{}: Targeting U+ (version 34 and above) disallows creating or retrieving a PendingIntent with FLAG_MUTABLE, an \
         implicit Intent within and without FLAG_NO_CREATE and FLAG_ALLOW_UNSAFE_IMPLICIT_INTENT for security reasons. To \
         retrieve an already existing PendingIntent, use FLAG_NO_CREATE, however, to create a new PendingIntent with an \
         implicit Intent use FLAG_IMMUTABLE.",
        session.app.package()
    );
    Err(env.throw_argument(&text))
}

impl Senders {
    /// The sender with the same purpose. Extras do not count.
    fn same(&self, env: &Env, wanted: &Wanted, last: Ref) -> Result<Option<Sender>, Thrown> {
        let fits = |s: &&Sender| {
            (s.kind, s.request) == (wanted.kind, wanted.request)
                && s.who == wanted.who
                && s.to.get(env) == wanted.to
                && (s.flags ^ wanted.flags) & (ONE_SHOT | IMMUTABLE) == 0
        };
        let all: Vec<Sender> = self.list.lock().iter().filter(fits).cloned().collect();
        for sender in all {
            let Some(own) = sender.intents.last() else { continue };
            if env.call(own.get(env), "filterEquals", "(Landroid/content/Intent;)Z", (last,))? {
                return Ok(Some(sender));
            }
        }
        Ok(None)
    }

    pub fn get(&self, env: &Env, wanted: &Wanted) -> Result<Ref, Thrown> {
        let mut intents = Vec::new();
        if !wanted.intents.is_null() {
            for intent in env.elements::<Ref>(wanted.intents)?.iter() {
                let text = "(Landroid/content/Intent;)V";
                let copy = env.new_object("android/content/Intent", text, (intent,))?;
                intents.push(Arc::new(env.global(copy)));
            }
        }
        let mut types = Vec::new();
        if !wanted.types.is_null() {
            for text in env.elements::<Ref>(wanted.types)?.iter() {
                types.push(java::string(env, text)?);
            }
        }
        let Some(last) = intents.last() else {
            return Err(env.throw_argument("a pending intent needs an intent"));
        };
        if let Some(known) = self.same(env, wanted, last.get(env))? {
            let object = known.object.get(env);
            if wanted.flags & CANCEL_CURRENT != 0 {
                self.cancel(env, object)?;
            } else {
                if wanted.flags & UPDATE_CURRENT != 0 {
                    let mut list = self.list.lock();
                    if let Some(sender) = list.iter_mut().find(|s| Arc::ptr_eq(&s.object, &known.object)) {
                        (sender.intents, sender.types) = (intents, types);
                    }
                }
                return Ok(object);
            }
        }
        if wanted.flags & NO_CREATE != 0 {
            return Ok(Ref::NULL);
        }
        check_open(env, wanted, last.get(env))?;
        let object = new_object(env)?;
        self.list.lock().push(Sender {
            object: Arc::new(env.global(object)),
            kind: wanted.kind,
            request: wanted.request,
            to: Arc::new(env.global(wanted.to)),
            who: wanted.who.clone(),
            intents,
            types,
            flags: wanted.flags,
            ends: Vec::new(),
        });
        Ok(object)
    }

    fn find(&self, env: &Env, object: Ref) -> Option<Sender> {
        self.list.lock().iter().find(|s| s.object.get(env) == object).cloned()
    }

    pub fn cancel(&self, env: &Env, object: Ref) -> Result<(), Thrown> {
        let ends = {
            let mut list = self.list.lock();
            let at = list.iter().position(|s| s.object.get(env) == object);
            at.map(|at| list.remove(at).ends).unwrap_or_default()
        };
        ends.iter().try_for_each(|end| {
            end.tell(env, |end| env.call(end, "send", "(ILandroid/os/Bundle;)V", (0, Ref::NULL)))
        })
    }

    /// Tells `end` when a sender is cancelled. False when that is so already.
    pub fn watch(&self, env: &Env, object: Ref, end: Ref) -> bool {
        let end = Given::new(env, end);
        let mut list = self.list.lock();
        let own = list.iter_mut().find(|s| s.object.get(env) == object);
        own.map(|s| s.ends.push(end)).is_some()
    }

    pub fn unwatch(&self, env: &Env, object: Ref, end: Ref) {
        let end = binder_of(env, end);
        if let Some(own) = self.list.lock().iter_mut().find(|s| s.object.get(env) == object) {
            own.ends.retain(|known| !known.has(env, end));
        }
    }

    /// Sends one. `extra` adds to the intent, if its maker allows it.
    pub fn send(
        &self,
        env: &Env,
        object: Ref,
        code: i32,
        extra: Ref,
        mime: Option<String>,
        finished: Ref,
    ) -> Result<i32, Thrown> {
        let options = StartOptions { request_code: -1, ..Default::default() };
        self.send_for(env, object, Sending { code, extra, mime, finished, flags: (0, 0), options })
    }

    /// Sends one and gives the result of `startActivity`, if it starts an activity.
    pub fn send_for(&self, env: &Env, object: Ref, sending: Sending) -> Result<i32, Thrown> {
        let Sending { code, extra, mime, finished, flags: (mask, values), options } = sending;
        let Some(sender) = self.find(env, object) else { return Ok(CANCELED) };
        if sender.flags & ONE_SHOT != 0 {
            self.cancel(env, object)?;
        }
        let (mut last, mut result) = (Ref::NULL, 0);
        for (n, intent) in sender.intents.iter().enumerate() {
            let text = "(Landroid/content/Intent;)V";
            let intent = env.new_object("android/content/Intent", text, (intent.get(env),))?;
            let is_last = n + 1 == sender.intents.len();
            if is_last && !extra.is_null() && sender.flags & IMMUTABLE == 0 {
                let text = "(Landroid/content/Intent;I)I";
                env.call::<i32>(intent, "fillIn", text, (extra, sender.flags & 0xff))?;
            }
            if is_last && mask != 0 && sender.flags & IMMUTABLE == 0 {
                let flags = env.field::<i32>(intent, "mFlags")? & !mask | values & mask;
                env.set_field(intent, "mFlags", flags)?;
            }
            let own = sender.types.get(n).cloned().flatten();
            let mime = mime.clone().filter(|_| is_last).or(own);
            let options = if is_last {
                options.clone()
            } else {
                StartOptions { request_code: -1, ..Default::default() }
            };
            result = self.send_one(env, &sender, intent, mime, code, finished, options)?;
            last = intent;
        }
        // The end of a broadcast is when all receivers had it.
        if !finished.is_null() && sender.kind != BROADCAST {
            let text = "(Landroid/content/Intent;ILjava/lang/String;Landroid/os/Bundle;ZZI)V";
            let arguments = (last, code, Ref::NULL, Ref::NULL, false, false, 0);
            env.call::<()>(finished, "performReceive", text, arguments)?;
        }
        Ok(result)
    }

    #[allow(clippy::too_many_arguments)] // One caller, which has just taken all of them apart.
    fn send_one(
        &self,
        env: &Env,
        sender: &Sender,
        intent: Ref,
        mime: Option<String>,
        code: i32,
        finished: Ref,
        options: StartOptions,
    ) -> Result<i32, Thrown> {
        match sender.kind {
            BROADCAST => {
                let outcome = Outcome { code, ..Outcome::default() };
                let (result_to, ordered) = (finished, !finished.is_null());
                let options = Options { mime, outcome, result_to, ordered, ..Options::default() };
                broadcasts(env).send(env, intent, options)?;
            }
            ACTIVITY => {
                if options.result_to.is_null() {
                    let text = "(I)Landroid/content/Intent;";
                    env.call::<Ref>(intent, "addFlags", text, (NEW_TASK,))?;
                }
                return super::tasks::open(env, intent, mime, options);
            }
            ACTIVITY_RESULT => {
                let stack = super::stack(env);
                stack.add_result(
                    env,
                    sender.to.get(env),
                    sender.who.clone(),
                    sender.request,
                    code,
                    intent,
                )?;
            }
            SERVICE | FOREGROUND_SERVICE => {
                services(env).start(env, intent, mime.as_deref())?;
            }
            _ => {}
        }
        Ok(0)
    }

    /// The kind of a sender, or 0.
    pub fn kind(&self, env: &Env, object: Ref) -> i32 {
        self.find(env, object).map_or(0, |s| s.kind)
    }

    pub fn is_activity(&self, env: &Env, object: Ref) -> bool {
        self.kind(env, object) == ACTIVITY
    }

    /// If the device knows who gets it. As on a phone, an intent that names both a package and a component does not count.
    pub fn has_target(&self, env: &Env, object: Ref) -> Result<bool, Thrown> {
        let known = self.list.lock().iter().find(|s| s.object.get(env) == object).map(|s| s.intents.clone());
        let Some(intents) = known else { return Ok(false) };
        for intent in &intents {
            let intent = intent.get(env);
            let has = |field: &str| env.field::<Ref>(intent, field).map(|value| !value.is_null());
            if !intent.is_null() && has("mPackage")? && has("mComponent")? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// `ActivityManager.PendingIntentInfo`.
    pub fn info(&self, env: &Env, object: Ref) -> Result<Ref, Thrown> {
        let Some(sender) = self.find(env, object) else { return Ok(Ref::NULL) };
        let package = env.new_string(crate::session::session(env).app.package())?;
        let arguments = (package, app_user(env) as i32, sender.flags & IMMUTABLE != 0, sender.kind);
        env.new_object("android/app/ActivityManager$PendingIntentInfo", "(Ljava/lang/String;IZI)V", arguments)
    }
}

/// Sends a `PendingIntent` with what `fill` puts into its extras.
pub(crate) fn fire(
    env: &Env,
    intent: Ref,
    fill: impl FnOnce(Ref) -> Result<(), Thrown>,
) -> Result<(), Thrown> {
    let extras = env.new_object("android/content/Intent", "()V", ())?;
    fill(extras)?;
    let types = "()Landroid/app/Application;";
    let context: Ref = env.call_static("android/app/ActivityThread", "currentApplication", types, ())?;
    let types = "(Landroid/content/Context;ILandroid/content/Intent;)V";
    let sent = env.call::<()>(intent, "send", types, (context, 0, extras));
    // The app has canceled it.
    env.ignore(sent);
    Ok(())
}
