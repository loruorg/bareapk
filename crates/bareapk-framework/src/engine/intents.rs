//! Intents of a controller.

use std::sync::mpsc::sync_channel;
use std::time::Duration;

use bareapk_control::{Failure, FailureKind, Intent, IntentKind, IntentValue};
use bareapk_shell::Answer;
use bareapk_vm::{Env, Ref, Thrown, Value};

use super::Runtime;
use crate::callback::far_callback;
use crate::java;
use crate::services::activity::{broadcasts, loading, services, stack::StartOptions, tasks};
use crate::services::needs::as_system;
use crate::services::package::{component_name, info};
use crate::session::session;

const TEXT: &str = "(Ljava/lang/String;)Landroid/content/Intent;";
/// `Intent.FLAG_ACTIVITY_NEW_TASK`.
const NEW_TASK: u32 = 0x1000_0000;

fn object(env: &Env, intent: &Intent) -> Result<Ref, Thrown> {
    let out = env.new_object("android/content/Intent", "()V", ())?;
    let set = |name: &str, value: &str| {
        let value = env.new_string(value)?;
        env.call::<Ref>(out, name, TEXT, (value,)).map(|_| ())
    };
    if let Some(action) = &intent.action {
        set("setAction", action)?;
    }
    for category in &intent.categories {
        set("addCategory", category)?;
    }
    if let Some(data) = &intent.data {
        let text = env.new_string(data)?;
        let uri = "(Ljava/lang/String;)Landroid/net/Uri;";
        let uri: Ref = env.call_static("android/net/Uri", "parse", uri, (text,))?;
        match &intent.mime_type {
            Some(mime) => {
                let text = "(Landroid/net/Uri;Ljava/lang/String;)Landroid/content/Intent;";
                env.call::<Ref>(out, "setDataAndType", text, (uri, env.new_string(mime)?))?;
            }
            None => {
                env.call::<Ref>(out, "setData", "(Landroid/net/Uri;)Landroid/content/Intent;", (uri,))?;
            }
        }
    } else if let Some(mime) = &intent.mime_type {
        set("setType", mime)?;
    }
    if let Some(name) = &intent.component {
        let session = session(env);
        // `package/.Name`, `.Name` and the full name are all in use.
        let (package, name) = match name.rsplit_once('/') {
            Some((package, name)) if !package.is_empty() => (package, name),
            _ => (session.app.package(), name.trim_start_matches('/')),
        };
        let class = if name.starts_with('.') { format!("{package}{name}") } else { name.to_owned() };
        let (package, class) = (env.new_string(package)?, env.new_string(&class)?);
        let text = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
        env.call::<Ref>(out, "setClassName", text, (package, class))?;
    }
    env.call::<Ref>(out, "setFlags", "(I)Landroid/content/Intent;", (intent.flags as i32,))?;
    if !intent.extras.is_empty() {
        let text = "(Landroid/os/Bundle;)Landroid/content/Intent;";
        env.call::<Ref>(out, "putExtras", text, (extras(env, intent)?,))?;
    }
    Ok(out)
}

/// The value of an extra as an object.
fn boxed(env: &Env, value: &IntentValue) -> Result<Ref, Thrown> {
    match value {
        IntentValue::String(v) => env.new_string(v),
        IntentValue::Bool(v) => env.new_object("java/lang/Boolean", "(Z)V", (*v,)),
        IntentValue::Int(v) => env.new_object("java/lang/Integer", "(I)V", (*v,)),
        IntentValue::Long(v) => env.new_object("java/lang/Long", "(J)V", (*v,)),
        IntentValue::Float(v) => env.new_object("java/lang/Float", "(F)V", (*v,)),
        IntentValue::Double(v) => env.new_object("java/lang/Double", "(D)V", (*v,)),
        IntentValue::Uri(v) => {
            let text = "(Ljava/lang/String;)Landroid/net/Uri;";
            env.call_static("android/net/Uri", "parse", text, (env.new_string(v)?,))
        }
        IntentValue::Component(v) => {
            let text = "(Ljava/lang/String;)Landroid/content/ComponentName;";
            let class = "android/content/ComponentName";
            env.call_static(class, "unflattenFromString", text, (env.new_string(v)?,))
        }
        IntentValue::Strings(v) => env.new_string_array(v),
        IntentValue::Ints(v) => env.new_array_from(v),
        IntentValue::Longs(v) => env.new_array_from(v),
        IntentValue::Floats(v) => env.new_array_from(v),
        IntentValue::Doubles(v) => env.new_array_from(v),
        IntentValue::List(v) => {
            let list = env.new_object("java/util/ArrayList", "()V", ())?;
            for item in v {
                env.call::<bool>(list, "add", "(Ljava/lang/Object;)Z", (boxed(env, item)?,))?;
            }
            Ok(list)
        }
    }
}

fn extras(env: &Env, intent: &Intent) -> Result<Ref, Thrown> {
    let out = env.new_object("android/os/Bundle", "()V", ())?;
    for (name, value) in &intent.extras {
        // The method takes each kind of value that an extra can have.
        let value = boxed(env, value)?;
        let text = "(Ljava/lang/String;Ljava/lang/Object;)V";
        env.call::<()>(out, "putObject", text, (env.new_string(name)?, value))?;
    }
    Ok(out)
}

/// An intent from outside is for the app. If one of its activities takes it, the system asks nobody who else could.
fn name_own(env: &Env, intent: Ref, mime: Option<&str>) -> Result<(), Thrown> {
    let set_package = "(Ljava/lang/String;)Landroid/content/Intent;";
    let named = java::text_field(env, intent, "mPackage")?.is_some();
    if named || !env.field::<Ref>(intent, "mComponent")?.is_null() {
        return Ok(());
    }
    let own = env.new_string(session(env).app.package())?;
    env.call::<Ref>(intent, "setPackage", set_package, (own,))?;
    let packages = crate::services::find(env, "package")?;
    let types = "(Landroid/content/Intent;Ljava/lang/String;JI)Landroid/content/pm/ResolveInfo;";
    let question = (intent, java::text(env, mime)?, 0i64, 0);
    let found: Ref = as_system(|| env.call(packages, "resolveIntent", types, question))?;
    env.call::<Ref>(intent, "setPackage", set_package, (Ref::NULL,))?;
    if !found.is_null() {
        let name = info::name_of(env, env.field(found, "activityInfo")?)?;
        let types = "(Landroid/content/ComponentName;)Landroid/content/Intent;";
        env.call::<Ref>(intent, "setComponent", types, (name,))?;
    }
    Ok(())
}

impl Runtime {
    /// Sends a broadcast of the shell, and gives what its receivers have left.
    pub(super) fn broadcast(&self, intent: Intent) -> Result<Answer, String> {
        /// As long as a phone waits for a receiver in the background.
        const PATIENCE: Duration = Duration::from_secs(60);
        let (tell, told) = sync_channel(1);
        let sent = self.on_main(move |env| {
            let object = object(env, &intent)?;
            let result_to = far_callback(env, "android/content/IIntentReceiver", move |env, call| {
                // `performReceive`, and `asBinder` that nobody calls inside of a process.
                if call.method().name() == "performReceive" {
                    let extras: Ref = call.get(env, 3)?;
                    let extras = match extras.non_null() {
                        Some(extras) => {
                            java::string(env, env.call(extras, "toString", "()Ljava/lang/String;", ())?)?
                        }
                        None => None,
                    };
                    let (code, data) = (call.get(env, 1)?, java::string(env, call.get(env, 2)?)?);
                    // The shell may have given up.
                    let _ = tell.try_send(Answer { code, data, extras });
                }
                Ok(Value::zero(call.method().shorty()[0]))
            })?;
            let from = broadcasts::Sender::Tool;
            let options =
                broadcasts::Options { from, ordered: true, result_to, ..broadcasts::Options::default() };
            broadcasts::broadcasts(env).send(env, object, options).map(drop)
        });
        sent.map_err(|e| e.message)?;
        told.recv_timeout(PATIENCE).map_err(|_| "a receiver does not end".to_owned())
    }

    pub(super) fn send(&self, mut intent: Intent) -> Result<(), Failure> {
        let kind = intent.kind;
        if kind == IntentKind::Activity {
            intent.flags |= NEW_TASK;
        }
        let found = self.on_main(move |env| {
            let object = object(env, &intent)?;
            match intent.kind {
                IntentKind::Activity => {
                    let mime = intent.mime_type;
                    name_own(env, object, mime.as_deref())?;
                    let options = StartOptions { request_code: -1, ..StartOptions::default() };
                    Ok(tasks::open(env, object, mime, options)? >= 0)
                }
                IntentKind::Service => {
                    // A person who starts a service of an app that was stopped wants it to run.
                    if let Some((package, _)) = component_name(env, env.field(object, "mComponent")?)? {
                        loading::allow(&session(env), &package);
                    }
                    Ok(!services::services(env).start(env, object, None)?.is_null())
                }
                IntentKind::Broadcast => {
                    let from = broadcasts::Sender::Tool;
                    let options = broadcasts::Options { from, ..broadcasts::Options::default() };
                    broadcasts::broadcasts(env).send(env, object, options).map(|_| true)
                }
            }
        })?;
        if found {
            return Ok(());
        }
        let what = if kind == IntentKind::Service { "service" } else { "activity" };
        Err(Failure::new(FailureKind::InvalidRequest, format!("the app has no {what} for this intent")))
    }
}
