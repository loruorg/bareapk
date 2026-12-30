//! Intents of a controller.

use bareapk_control::{Failure, FailureKind, Intent, IntentKind, IntentValue};
use bareapk_vm::{Env, Ref, Thrown};

use super::Runtime;
use crate::services::activity::{broadcasts, services, stack::StartOptions, tasks};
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
    for (name, value) in &intent.extras {
        put(env, out, name, value)?;
    }
    Ok(out)
}

fn put(env: &Env, intent: Ref, name: &str, value: &IntentValue) -> Result<(), Thrown> {
    let name = env.new_string(name)?;
    const RESULT: &str = "Landroid/content/Intent;";
    let text = |kind: &str| format!("(Ljava/lang/String;{kind}){RESULT}");
    let done: Result<Ref, Thrown> = match value {
        IntentValue::String(v) => {
            let v = env.new_string(v)?;
            env.call(intent, "putExtra", &text("Ljava/lang/String;"), (name, v))
        }
        IntentValue::Bool(v) => env.call(intent, "putExtra", &text("Z"), (name, *v)),
        IntentValue::Int(v) => env.call(intent, "putExtra", &text("I"), (name, *v)),
        IntentValue::Long(v) => env.call(intent, "putExtra", &text("J"), (name, *v)),
        IntentValue::Float(v) => env.call(intent, "putExtra", &text("F"), (name, *v)),
        IntentValue::Strings(v) => {
            let v = env.new_string_array(v)?;
            env.call(intent, "putExtra", &text("[Ljava/lang/String;"), (name, v))
        }
    };
    done.map(|_| ())
}

impl Runtime {
    pub(super) fn send(&self, mut intent: Intent) -> Result<(), Failure> {
        let kind = intent.kind;
        if kind == IntentKind::Activity {
            intent.flags |= NEW_TASK;
        }
        let found = self.on_main(move |env| {
            let object = object(env, &intent)?;
            match intent.kind {
                IntentKind::Activity => {
                    let options = StartOptions { request_code: -1, ..StartOptions::default() };
                    Ok(tasks::open(env, object, None, options)? >= 0)
                }
                IntentKind::Service => Ok(!services::services(env).start(env, object, None)?.is_null()),
                IntentKind::Broadcast => {
                    let options = broadcasts::Options::default();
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
