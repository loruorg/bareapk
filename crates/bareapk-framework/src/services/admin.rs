//! `IDevicePolicyManager`: apps that a person has made administrators of the device. There is no lock screen, so locking the
//! device does nothing, and it is encrypted with a key for each user, as phones are.

use std::sync::{Arc, OnceLock};

use bareapk_apk::manifest::Component;
use bareapk_vm::{Env, Ref, Thrown};

use super::Context;
use super::activity::broadcasts::{self, broadcasts};
use super::bound;
use super::enabled::Enabled;
use super::package::component_name;
use crate::java;
use crate::session::{Session, session};

const ACTION: &str = "android.app.action.DEVICE_ADMIN_ENABLED";
const DISABLED: &str = "android.app.action.DEVICE_ADMIN_DISABLED";
const FILE: &str = "admins.json";
/// `DevicePolicyManager.ENCRYPTION_STATUS_ACTIVE_PER_USER`.
const ENCRYPTED: i32 = 5;

pub(crate) struct Admins {
    session: Arc<Session>,
    enabled: Enabled,
}

type A = Arc<Admins>;

#[derive(Default)]
struct Slot(OnceLock<A>);

pub(crate) fn admins(env: &Env) -> A {
    let make = || {
        let session = session(env);
        Arc::new(Admins { enabled: Enabled::open(&session, FILE), session })
    };
    env.vm().extension::<Slot>().0.get_or_init(make).clone()
}

impl Admins {
    pub fn components(&self) -> impl Iterator<Item = &Component> {
        let app = &self.session.app;
        let is_admin = |c: &&Component| c.filters.iter().any(|f| f.actions.iter().any(|a| a == ACTION));
        app.manifest.receivers.iter().filter(is_admin).filter(|c| app.is_enabled(c))
    }

    pub fn is_on(&self, class: &str) -> bool {
        self.enabled.has(class)
    }

    pub fn switch(&self, env: &Env, class: &str, on: bool) -> Result<(), Thrown> {
        if !self.enabled.set(class, on) {
            return Ok(());
        }
        let intent = bound::intent_for(env, &self.session, if on { ACTION } else { DISABLED }, class)?;
        broadcasts(env).send(env, intent, broadcasts::Options::default()).map(|_| ())
    }

    fn names(&self, env: &Env) -> Result<Ref, Thrown> {
        let all = self.enabled.all();
        if all.is_empty() {
            return Ok(Ref::NULL);
        }
        java::list(env, all, |class| {
            let names = (env.new_string(self.session.app.package())?, env.new_string(&class)?);
            env.new_object("android/content/ComponentName", "(Ljava/lang/String;Ljava/lang/String;)V", names)
        })
    }
}

fn class_of(env: &Env, name: Ref) -> Result<String, Thrown> {
    Ok(component_name(env, name)?.map(|(_, class)| class).unwrap_or_default())
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    context
        .service(admins(env))
        .method("isAdminActive", |a: &A, env: &Env, name: Ref| {
            Ok::<_, Thrown>(a.is_on(&class_of(env, name)?))
        })
        .method("getActiveAdmins", |a: &A, env: &Env| a.names(env))
        .method("packageHasActiveAdmins", |a: &A, _: &Env| !a.enabled.all().is_empty())
        .method("removeActiveAdmin", |a: &A, env: &Env, name: Ref| {
            a.switch(env, &class_of(env, name)?, false)
        })
        .method("hasGrantedPolicy", |a: &A, env: &Env, name: Ref| {
            Ok::<_, Thrown>(a.is_on(&class_of(env, name)?))
        })
        // Nobody but the person owns the device.
        .method("getDeviceOwnerComponent", |_: &A, _: &Env| Ref::NULL)
        .method("getProfileOwnerAsUser", |_: &A, _: &Env| Ref::NULL)
        .method("isDeviceProvisioned", |_: &A, _: &Env| true)
        .method("getCameraDisabled", |_: &A, _: &Env| false)
        .method("getStorageEncryptionStatus", |_: &A, _: &Env| ENCRYPTED)
        // The person at the computer locks the computer, and an app cannot.
        .method("lockNow", |_: &A, _: &Env| {})
        .method("isDeviceSecure", |_: &A, _: &Env| false)
        .build(env)
}
