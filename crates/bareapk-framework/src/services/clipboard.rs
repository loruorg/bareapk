//! `IClipboard`: one clip, which the controller can read and write too.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use bareapk_control::Event;
use bareapk_vm::{Env, Global, Ref, Thrown, Vm};
use parking_lot::Mutex;

use super::Context;
use super::given::{Given, binder_of};
use crate::java;
use crate::session::session;

/// `ClipDescription.CLASSIFICATION_NOT_PERFORMED`.
const CLASSIFICATION_NOT_PERFORMED: i32 = 2;

#[derive(Default)]
pub(crate) struct Clipboard {
    /// `ClipData`.
    clip: Mutex<Option<Arc<Global>>>,
    listeners: Mutex<Vec<Given>>,
}

pub(crate) fn of(vm: &Vm) -> Arc<Clipboard> {
    vm.extension::<Clipboard>()
}

impl Clipboard {
    fn clip(&self, env: &Env) -> Ref {
        let clip = self.clip.lock().clone();
        clip.map_or(Ref::NULL, |c| c.get(env))
    }

    /// Keeps a clip of its own, so the app can go on to use its object.
    fn set(&self, env: &Env, clip: Ref) -> Result<(), Thrown> {
        let clip = java::copy(env, clip)?;
        if !clip.is_null() {
            let text = "()Landroid/content/ClipDescription;";
            let description: Ref = env.call(clip, "getDescription", text, ())?;
            let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_millis() as i64);
            env.set_field(description, "mTimeStamp", now)?;
            // Nothing here looks for addresses and dates in the text. Without this, apps wait for the end of that search.
            java::set_known(env, description, "mClassificationStatus", CLASSIFICATION_NOT_PERFORMED)?;
        }
        *self.clip.lock() = (!clip.is_null()).then(|| Arc::new(env.global(clip)));
        let listeners = self.listeners.lock().clone();
        for listener in listeners {
            env.call::<()>(listener.get(env), "dispatchPrimaryClipChanged", "()V", ())?;
        }
        Ok(())
    }

    /// A new clip of the app, which the host hears of.
    fn copy(&self, env: &Env, clip: Ref) -> Result<(), Thrown> {
        self.set(env, clip)?;
        session(env).host.event(Event::Clipboard);
        Ok(())
    }

    fn clear(&self, env: &Env) -> Result<(), Thrown> {
        self.copy(env, Ref::NULL)
    }

    /// The clip for an app, which can change its object.
    fn given(&self, env: &Env) -> Result<Ref, Thrown> {
        java::copy(env, self.clip(env))
    }

    fn description(&self, env: &Env) -> Result<Ref, Thrown> {
        match self.clip(env) {
            Ref::NULL => Ok(Ref::NULL),
            clip => {
                java::copy(env, env.call(clip, "getDescription", "()Landroid/content/ClipDescription;", ())?)
            }
        }
    }

    pub fn text(&self, env: &Env) -> Result<Option<String>, Thrown> {
        let clip = self.clip(env);
        if clip.is_null() || env.call::<i32>(clip, "getItemCount", "()I", ())? == 0 {
            return Ok(None);
        }
        let item: Ref = env.call(clip, "getItemAt", "(I)Landroid/content/ClipData$Item;", (0,))?;
        java::string(env, env.call(item, "getText", "()Ljava/lang/CharSequence;", ())?)
    }

    pub fn set_text(&self, env: &Env, text: &str) -> Result<(), Thrown> {
        let descriptor = "(Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Landroid/content/ClipData;";
        let text = env.new_string(text)?;
        let clip =
            env.call_static("android/content/ClipData", "newPlainText", descriptor, (Ref::NULL, text))?;
        self.set(env, clip)
    }

    fn has_text(&self, env: &Env) -> Result<bool, Thrown> {
        Ok(self.text(env)?.is_some_and(|t| !t.is_empty()))
    }

    fn listen(&self, env: &Env, listener: Ref) {
        let listener = Given::new(env, listener);
        self.listeners.lock().push(listener);
    }

    fn forget(&self, env: &Env, listener: Ref) {
        let binder = binder_of(env, listener);
        self.listeners.lock().retain(|l| !l.has(env, binder));
    }
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type C = Arc<Clipboard>;
    context
        .service(of(env.vm()))
        .method("getPrimaryClip", |c: &C, env: &Env| c.given(env))
        .method("getPrimaryClipDescription", |c: &C, env: &Env| c.description(env))
        .method("hasPrimaryClip", |c: &C, env: &Env| !c.clip(env).is_null())
        .method("hasClipboardText", |c: &C, env: &Env| c.has_text(env))
        .method("setPrimaryClip", |c: &C, env: &Env, clip: Ref| c.copy(env, clip))
        .method("setPrimaryClipAsPackage", |c: &C, env: &Env, clip: Ref| c.copy(env, clip))
        .method("clearPrimaryClip", |c: &C, env: &Env| c.clear(env))
        .method("addPrimaryClipChangedListener", |c: &C, env: &Env, listener: Ref| c.listen(env, listener))
        .method("removePrimaryClipChangedListener", |c: &C, env: &Env, listener: Ref| c.forget(env, listener))
        .method("areClipboardAccessNotificationsEnabledForUser", |_: &C, _: &Env| false)
        .build(env)
}
