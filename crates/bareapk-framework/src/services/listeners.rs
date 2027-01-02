//! `NotificationListenerService`: services of the app that a person lets read the notifications of the device.

use std::sync::{Arc, OnceLock};

use bareapk_apk::manifest::Component;
use bareapk_vm::{Env, Global, Ref, Thrown, Value};
use parking_lot::Mutex;

use super::activity::loading;
use super::alarm;
use super::bound::{self, Bound};
use super::notification;
use super::package::component_name;
use super::switched::Switched;
use crate::callback::far_callback;
use crate::java;
use crate::session::{Session, session};

const ACTION: &str = "android.service.notification.NotificationListenerService";
/// Names the services that a person has allowed.
pub(super) const SETTING: &str = "enabled_notification_listeners";
const SWITCHED: Switched = Switched(SETTING);
const RANKING: &str = "android/service/notification/NotificationListenerService$Ranking";
/// `NotificationListenerService.REASON_APP_CANCEL`, and `NotificationManager.IMPORTANCE_DEFAULT`.
const REASON_APP: i32 = 8;
const IMPORTANCE_DEFAULT: i32 = 3;
/// Milliseconds until a service is bound again: after the end of its process, and after somebody has stopped the app.
const AFTER_END: i64 = 1000;
const AFTER_STOP: i64 = 10_000;

struct Running {
    class: String,
    /// `INotificationListener`, once the service has answered.
    client: Option<Arc<Global>>,
    bound: Option<Bound>,
}

pub(crate) struct Listeners {
    session: Arc<Session>,
    running: Mutex<Vec<Running>>,
}

type L = Arc<Listeners>;

#[derive(Default)]
struct Slot(OnceLock<L>);

pub(crate) fn listeners(env: &Env) -> L {
    let make = || Arc::new(Listeners { session: session(env), running: Mutex::default() });
    env.vm().extension::<Slot>().0.get_or_init(make).clone()
}

/// Starts the services that were on when the device was last used.
pub(crate) fn start(env: &Env) -> Result<(), Thrown> {
    if SWITCHED.all(env).is_empty() { Ok(()) } else { follow(env) }
}

/// Starts and ends services as the setting says.
pub(super) fn follow(env: &Env) -> Result<(), Thrown> {
    let (all, wanted) = (listeners(env), SWITCHED.all(env));
    let gone: Vec<Running> = all.running.lock().extract_if(.., |r| !wanted.contains(&r.class)).collect();
    gone.into_iter().filter_map(|r| r.bound).try_for_each(|bound| bound.end(env))?;
    wanted.iter().try_for_each(|class| all.connect(env, class))
}

/// An array with a `Ranking` for each notification, as `NotificationRankingUpdate`.
fn rankings(env: &Env) -> Result<Ref, Thrown> {
    let keys = notification::keys(env)?;
    let array = java::array(env, RANKING, keys.iter().enumerate(), |(at, key)| {
        let out = env.new_object(RANKING, "()V", ())?;
        java::set_known(env, out, "mKey", env.new_string(key)?)?;
        java::set_known(env, out, "mRank", at as i32)?;
        java::set_known(env, out, "mMatchesInterruptionFilter", true)?;
        java::set_known(env, out, "mImportance", IMPORTANCE_DEFAULT)?;
        java::set_known(env, out, "mShowBadge", true)?;
        Ok(out)
    })?;
    let types = format!("([L{RANKING};)V");
    env.new_object("android/service/notification/NotificationRankingUpdate", &types, (array,))
}

/// The object from which a service takes a notification.
fn holder(env: &Env, notification: Ref) -> Result<Ref, Thrown> {
    let kept = env.global(notification);
    far_callback(env, "android/service/notification/IStatusBarNotificationHolder", move |env, call| {
        Ok(Value::Ref(if call.method().name() == "get" { kept.get(env) } else { Ref::NULL }))
    })
}

impl Listeners {
    pub fn components(&self) -> impl Iterator<Item = &Component> {
        bound::components(&self.session, ACTION)
    }

    pub fn is_on(&self, env: &Env, class: &str) -> bool {
        SWITCHED.has(env, class)
    }

    pub fn has_any(&self, env: &Env) -> bool {
        !SWITCHED.all(env).is_empty()
    }

    pub fn switch(&self, env: &Env, class: &str, on: bool) -> Result<(), Thrown> {
        SWITCHED.set(env, class, on)
    }

    fn connect(self: &Arc<Self>, env: &Env, class: &str) -> Result<(), Thrown> {
        // A new version of the app may not have the service any more.
        if !self.components().any(|c| c.name == class) || self.running.lock().iter().any(|r| r.class == class)
        {
            return Ok(());
        }
        self.running.lock().push(Running { class: class.to_owned(), client: None, bound: None });
        // The system starts it, also for an app that was stopped.
        loading::allow(&self.session, self.session.app.package());
        let intent = bound::intent_for(env, &self.session, ACTION, class)?;
        let (own, name) = (self.clone(), class.to_owned());
        let (other, gone) = (self.clone(), class.to_owned());
        let bound = Bound::that_ends(
            env,
            intent,
            move |env, binder| own.connected(env, &name, binder),
            move |env, is_stopped| other.lost(env, &gone, is_stopped),
        )?;
        if let Some(running) = self.running.lock().iter_mut().find(|r| r.class == class) {
            running.bound = Some(bound);
        }
        Ok(())
    }

    fn connected(&self, env: &Env, class: &str, binder: Ref) -> Result<(), Thrown> {
        const STUB: &str = "android/service/notification/INotificationListener$Stub";
        let types = "(Landroid/os/IBinder;)Landroid/service/notification/INotificationListener;";
        let client: Ref = env.call_static(STUB, "asInterface", types, (binder,))?;
        if let Some(running) = self.running.lock().iter_mut().find(|r| r.class == class) {
            running.client = Some(Arc::new(env.global(client)));
        }
        let types = "(Landroid/service/notification/NotificationRankingUpdate;)V";
        env.call(client, "onListenerConnected", types, (rankings(env)?,))
    }

    /// The service is gone with its process. The system goes on and binds it again.
    fn lost(&self, env: &Env, class: &str, is_stopped: bool) -> Result<(), Thrown> {
        let gone: Vec<Running> = self.running.lock().extract_if(.., |r| r.class == class).collect();
        alarm::after(env, if is_stopped { AFTER_STOP } else { AFTER_END }, start);
        gone.into_iter().filter_map(|r| r.bound).try_for_each(|bound| bound.end(env))
    }

    fn clients(&self) -> Vec<Arc<Global>> {
        self.running.lock().iter().filter_map(|r| r.client.clone()).collect()
    }
}

/// Tells the listeners about a `StatusBarNotification` that is new, or that is gone.
pub(crate) fn tell(env: &Env, notification: Ref, is_gone: bool) -> Result<(), Thrown> {
    let Some(all) = env.vm().extension::<Slot>().0.get().cloned() else { return Ok(()) };
    for client in all.clients() {
        let (client, holder, update) = (client.get(env), holder(env, notification)?, rankings(env)?);
        const HOLDER: &str = "Landroid/service/notification/IStatusBarNotificationHolder;";
        const UPDATE: &str = "Landroid/service/notification/NotificationRankingUpdate;";
        if is_gone {
            let types = format!("({HOLDER}{UPDATE}Landroid/service/notification/NotificationStats;I)V");
            env.call::<()>(client, "onNotificationRemoved", &types, (holder, update, Ref::NULL, REASON_APP))?;
        } else {
            env.call::<()>(
                client,
                "onNotificationPosted",
                &format!("({HOLDER}{UPDATE})V"),
                (holder, update),
            )?;
        }
    }
    Ok(())
}

/// If a person lets a service, named by its `ComponentName`, read the notifications.
pub(crate) fn is_granted(env: &Env, name: Ref) -> Result<bool, Thrown> {
    let class = component_name(env, name)?.map(|(_, class)| class).unwrap_or_default();
    Ok(listeners(env).is_on(env, &class))
}
