//! `IClipboard`: one clip, which the controller can read and write too.

use std::sync::Arc;

use bareapk_control::Event;
use bareapk_vm::{Env, Global, Ref, Thrown, Vm};
use parking_lot::Mutex;

use super::Context;
use crate::java;
use crate::session::session;

#[derive(Default)]
pub(crate) struct Clipboard {
    /// `ClipData`.
    clip: Mutex<Option<Arc<Global>>>,
    listeners: Mutex<Vec<Arc<Global>>>,
}

pub(crate) fn of(vm: &Vm) -> Arc<Clipboard> {
    vm.extension::<Clipboard>()
}

impl Clipboard {
    fn clip(&self, env: &Env) -> Ref {
        let clip = self.clip.lock().clone();
        clip.map_or(Ref::NULL, |c| c.get(env))
    }

    fn set(&self, env: &Env, clip: Ref) -> Result<(), Thrown> {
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

    fn description(&self, env: &Env) -> Result<Ref, Thrown> {
        match self.clip(env) {
            Ref::NULL => Ok(Ref::NULL),
            clip => env.call(clip, "getDescription", "()Landroid/content/ClipDescription;", ()),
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
        self.listeners.lock().push(Arc::new(env.global(listener)));
    }

    fn forget(&self, env: &Env, listener: Ref) {
        self.listeners.lock().retain(|l| l.get(env) != listener);
    }
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type C = Arc<Clipboard>;
    context
        .service(of(env.vm()))
        .method("getPrimaryClip", |c: &C, env: &Env| c.clip(env))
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
