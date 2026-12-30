//! `IDevicePolicyManager`: apps that a person has made an administrator of the device. The device has no code to unlock it and
//! no other app, so what an administrator can do is to turn the screen off and to erase the data.

use bareapk_apk::manifest::Component;
use bareapk_control::ExitReason;
use bareapk_vm::{Env, Ref, Thrown};

use super::Context;
use super::activity::{broadcasts, sleep};
use super::package::component_name;
use super::provider::settings;
use crate::java;
use crate::session::session;

/// The setting with the classes of the administrators, with colons between them. Only this device has it.
const TABLE: &str = "secure";
const SETTING: &str = "bareapk_device_admins";

/// `DevicePolicyManager.ENCRYPTION_STATUS_ACTIVE_PER_USER`.
const ENCRYPTED: i32 = 5;

struct Policy;

/// The classes of the receivers that are administrators.
fn active(env: &Env) -> Vec<String> {
    let all = settings::of(env.vm()).map(|s| s.all(TABLE)).unwrap_or_default();
    let value = all.into_iter().find(|(name, _)| name == SETTING).map(|(_, value)| value).unwrap_or_default();
    value.split(':').filter(|c| !c.is_empty()).map(str::to_owned).collect()
}

/// The receivers that can be administrators.
pub(crate) fn components(env: &Env) -> Vec<Component> {
    const ACTION: &str = "android.app.action.DEVICE_ADMIN_ENABLED";
    let session = session(env);
    let is_admin =
        |c: &&Component| c.filters.iter().any(|f| f.has_action(ACTION)) && session.app.is_enabled(c);
    session.app.manifest.receivers.iter().filter(is_admin).cloned().collect()
}

pub(crate) fn is_on(env: &Env, class: &str) -> bool {
    active(env).iter().any(|c| c == class)
}

/// The class of a receiver of the app.
fn class_of(env: &Env, component: Ref) -> Result<Option<String>, Thrown> {
    let own = session(env);
    Ok(component_name(env, component)?.filter(|(p, _)| p == own.app.package()).map(|(_, class)| class))
}

pub(crate) fn is_active(env: &Env, component: Ref) -> Result<bool, Thrown> {
    Ok(class_of(env, component)?.is_some_and(|class| active(env).contains(&class)))
}

/// Makes a receiver an administrator, or takes that back, and tells it.
pub(crate) fn switch(env: &Env, component: Ref, on: bool) -> Result<(), Thrown> {
    let Some(class) = class_of(env, component)? else { return Ok(()) };
    let mut all = active(env);
    let before = all.contains(&class);
    if before == on {
        return Ok(());
    }
    all.retain(|c| *c != class);
    if on {
        all.push(class);
    }
    if let Some(settings) = settings::of(env.vm()) {
        settings.set(TABLE, SETTING, Some(&all.join(":")));
    }
    let action = if on { "ENABLED" } else { "DISABLED" };
    let action = env.new_string(&format!("android.app.action.DEVICE_ADMIN_{action}"))?;
    let intent = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", (action,))?;
    let text = "(Landroid/content/ComponentName;)Landroid/content/Intent;";
    env.call::<Ref>(intent, "setComponent", text, (component,))?;
    broadcasts::broadcasts(env).send(env, intent, broadcasts::Options::default()).map(drop)
}

/// Like [`switch`], for the class of a receiver.
pub(crate) fn switch_class(env: &Env, class: &str, on: bool) -> Result<(), Thrown> {
    let names = (env.new_string(session(env).app.package())?, env.new_string(class)?);
    let types = "(Ljava/lang/String;Ljava/lang/String;)V";
    switch(env, env.new_object("android/content/ComponentName", types, names)?, on)
}

impl Policy {
    fn all(&self, env: &Env) -> Result<Ref, Thrown> {
        let all = active(env);
        if all.is_empty() {
            return Ok(Ref::NULL);
        }
        let own = session(env);
        java::list(env, all, |class| {
            let names = (env.new_string(own.app.package())?, env.new_string(&class)?);
            let text = "(Ljava/lang/String;Ljava/lang/String;)V";
            env.new_object("android/content/ComponentName", text, (names.0, names.1))
        })
    }

    /// Erases the device. All that this one has are the data of the app.
    fn wipe(&self, env: &Env) -> Result<(), Thrown> {
        if active(env).is_empty() {
            let text = "the caller is no administrator of the device";
            return Err(env.throw("java/lang/SecurityException", text));
        }
        let own = session(env);
        let folder = own.app.data_dir();
        // The app must not write again what is deleted.
        own.end(ExitReason::Stopped);
        // What a program of the host still holds open goes with the profile.
        let _ = crate::files::remove_all(env.vm().os(), &folder);
        Ok(())
    }
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type P = Policy;
    let never = |_: &P, _: &Env| false;
    let nothing = |_: &P, _: &Env| Ref::NULL;
    let is_admin = |_: &P, env: &Env, component: Ref, _user: i32| is_active(env, component);
    context
        .service(Policy)
        .method("isAdminActive", is_admin)
        // An administrator has the policies of its description, and a person has seen them.
        .method("hasGrantedPolicy", is_admin)
        .method("getActiveAdmins", Policy::all)
        .method("packageHasActiveAdmins", |_: &P, env: &Env, package: String, _user: i32| {
            package == session(env).app.package() && !active(env).is_empty()
        })
        .method("removeActiveAdmin", |_: &P, env: &Env, component: Ref, _user: i32| {
            switch(env, component, false)
        })
        .method("isRemovingAdmin", |_: &P, _: &Env, _component: Ref, _user: i32| false)
        .method("lockNow", |_: &P, env: &Env| sleep::sleep(env))
        .method("wipeDataWithReason", Policy::wipe)
        .method("isDeviceProvisioned", |_: &P, _: &Env| true)
        .method("getDeviceOwnerComponent", nothing)
        .method("getProfileOwnerAsUser", nothing)
        .method("getCameraDisabled", never)
        .method("getStorageEncryptionStatus", |_: &P, _: &Env| ENCRYPTED)
        .build(env)
}
