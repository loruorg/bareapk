//! `INotificationManager`: notifications and their channels. The host hears how many there are, and a controller can read
//! them.

use std::sync::{Arc, OnceLock};

use bareapk_control::{Event, NotificationInfo};
use bareapk_vm::{Env, Global, Ref, Thrown, Vm};
use parking_lot::Mutex;

use super::{Context, toast};
use crate::java;
use crate::session::Session;

/// `NotificationManager.IMPORTANCE_DEFAULT`, `INTERRUPTION_FILTER_ALL`, and the first platform that asks for a permission.
const IMPORTANCE_DEFAULT: i32 = 3;
const FILTER_ALL: i32 = 1;
const ASKS_FROM: i32 = 33;
const PERMISSION: &str = "android.permission.POST_NOTIFICATIONS";

#[derive(Clone)]
struct Posted {
    id: i32,
    tag: Option<String>,
    /// `Notification`.
    object: Arc<Global>,
    time: i64,
}

type Named = Mutex<Vec<(String, Arc<Global>)>>;

#[derive(Default)]
pub(crate) struct Notifications {
    posted: Mutex<Vec<Posted>>,
    /// `NotificationChannel` objects and their groups, by ID.
    channels: Named,
    groups: Named,
}

#[derive(Default)]
struct Slot(OnceLock<Arc<Notifications>>);

/// The notifications, if the app has used any.
pub(crate) fn of(vm: &Vm) -> Option<Arc<Notifications>> {
    vm.extension::<Slot>().0.get().cloned()
}

type N = Arc<Notifications>;

fn is_allowed(session: &Session) -> bool {
    session.app.manifest.target_sdk < ASKS_FROM || session.app.has_permission(PERMISSION)
}

fn find(all: &Named, env: &Env, id: &str) -> Ref {
    all.lock().iter().find(|(i, _)| i == id).map_or(Ref::NULL, |(_, o)| o.get(env))
}

fn get(all: &Named, env: &Env, id: Option<String>) -> Result<Ref, Thrown> {
    java::copy(env, find(all, env, &id.unwrap_or_default()))
}

fn list(all: &Named, env: &Env) -> Result<Ref, Thrown> {
    let objects: Vec<_> = all.lock().iter().map(|(_, o)| o.clone()).collect();
    let list = java::list(env, objects, |o| java::copy(env, o.get(env)))?;
    java::slice(env, list)
}

impl Notifications {
    fn changed(&self, session: &Session) {
        let count = self.posted.lock().len() as u32;
        session.host.event(Event::Notifications { count });
    }

    fn post(
        &self,
        env: &Env,
        session: &Session,
        tag: Option<String>,
        id: i32,
        object: Ref,
    ) -> Result<(), Thrown> {
        if !is_allowed(session) {
            return Ok(());
        }
        let object: Ref = env.call(object, "clone", "()Landroid/app/Notification;", ())?;
        let time =
            env.vm().os().clock_gettime(bareapk_os::abi::CLOCK_REALTIME).unwrap_or_default() / 1_000_000;
        let new = Posted { id, tag, object: Arc::new(env.global(object)), time };
        {
            let mut posted = self.posted.lock();
            posted.retain(|p| (p.id, &p.tag) != (new.id, &new.tag));
            posted.push(new);
        }
        self.changed(session);
        Ok(())
    }

    fn cancel(&self, session: &Session, which: impl Fn(&Posted) -> bool) {
        let gone = {
            let mut posted = self.posted.lock();
            let before = posted.len();
            posted.retain(|p| !which(p));
            before != posted.len()
        };
        if gone {
            self.changed(session);
        }
    }

    /// Adds channels. Those that exist keep the choices of the person who uses the device, and get only a new name.
    fn add_channels(&self, env: &Env, slice: Ref) -> Result<(), Thrown> {
        java::for_each(env, env.call(slice, "getList", "()Ljava/util/List;", ())?, |channel| {
            let id = java::string(env, env.call(channel, "getId", "()Ljava/lang/String;", ())?)?;
            let id = id.unwrap_or_default();
            let old = find(&self.channels, env, &id);
            if old.is_null() {
                let kept = java::copy(env, channel)?;
                self.channels.lock().push((id, Arc::new(env.global(kept))));
                return Ok(());
            }
            // An app can make its channel less important, and only the person can make it more important.
            let importance: i32 = env.call(channel, "getImportance", "()I", ())?;
            if importance < env.call(old, "getImportance", "()I", ())? {
                env.call::<()>(old, "setImportance", "(I)V", (importance,))?;
            }
            let name: Ref = env.call(channel, "getName", "()Ljava/lang/CharSequence;", ())?;
            env.call::<()>(old, "setName", "(Ljava/lang/CharSequence;)V", (name,))?;
            let text: Ref = env.call(channel, "getDescription", "()Ljava/lang/String;", ())?;
            env.call(old, "setDescription", "(Ljava/lang/String;)V", (text,))
        })
    }

    fn add_groups(&self, env: &Env, slice: Ref) -> Result<(), Thrown> {
        java::for_each(env, env.call(slice, "getList", "()Ljava/util/List;", ())?, |group| {
            let id = java::string(env, env.call(group, "getId", "()Ljava/lang/String;", ())?)?;
            let id = id.unwrap_or_default();
            let group = java::copy(env, group)?;
            let mut groups = self.groups.lock();
            groups.retain(|(known, _)| *known != id);
            groups.push((id, Arc::new(env.global(group))));
            Ok(())
        })
    }

    /// An array of `StatusBarNotification`.
    fn active(&self, env: &Env, session: &Session) -> Result<Ref, Thrown> {
        let posted = self.posted.lock().clone();
        let class = "android/service/notification/StatusBarNotification";
        java::array(env, class, posted, |p| {
            let package = env.new_string(session.app.package())?;
            let tag = java::text(env, p.tag.as_deref())?;
            let user: Ref = env.static_field("android/os/UserHandle", "SYSTEM")?;
            let text = "(Ljava/lang/String;Ljava/lang/String;ILjava/lang/String;IILandroid/app/Notification;\
                        Landroid/os/UserHandle;Ljava/lang/String;J)V";
            let (uid, pid) = (env.vm().os().getuid() as i32, env.vm().os().getpid());
            let object = p.object.get(env);
            env.new_object(
                class,
                text,
                (package, package, p.id, tag, uid, pid, object, user, Ref::NULL, p.time),
            )
        })
    }

    /// The newest first, for a controller.
    pub fn infos(&self, env: &Env) -> Result<Vec<NotificationInfo>, Thrown> {
        let posted = self.posted.lock().clone();
        let mut out = Vec::new();
        for p in posted.iter().rev() {
            let object = p.object.get(env);
            let extras: Ref = env.field(object, "extras")?;
            let text = |name: &str| -> Result<String, Thrown> {
                let descriptor = "(Ljava/lang/String;)Ljava/lang/CharSequence;";
                let name = env.new_string(name)?;
                Ok(java::string(env, env.call(extras, "getCharSequence", descriptor, (name,))?)?
                    .unwrap_or_default())
            };
            let channel = env.call(object, "getChannelId", "()Ljava/lang/String;", ())?;
            out.push(NotificationInfo {
                id: p.id,
                tag: p.tag.clone(),
                channel: java::string(env, channel)?,
                title: text("android.title")?,
                text: text("android.text")?,
            });
        }
        Ok(out)
    }
}

/// The value behind the service.
struct Manager {
    all: N,
    session: Arc<Session>,
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type M = Manager;
    let all = env.vm().extension::<Slot>().0.get_or_init(Arc::default).clone();
    fn quiet(_: &M, _: &Env) {}
    context
        .service(M { all, session: context.session.clone() })
        .method(
            "enqueueNotificationWithTag",
            |m: &M, env: &Env, _: Ref, _: Ref, tag: Option<String>, id: i32, object: Ref| {
                m.all.post(env, &m.session, tag, id, object)
            },
        )
        .method(
            "cancelNotificationWithTag",
            |m: &M, _: &Env, _: Ref, _: Ref, tag: Option<String>, id: i32| {
                m.all.cancel(&m.session, |p| p.id == id && p.tag == tag);
            },
        )
        .method("cancelAllNotifications", |m: &M, _: &Env| m.all.cancel(&m.session, |_| true))
        .method("getActiveNotifications", |m: &M, env: &Env| m.all.active(env, &m.session))
        .method("getActiveNotificationsWithAttribution", |m: &M, env: &Env| m.all.active(env, &m.session))
        .method("getAppActiveNotifications", |m: &M, env: &Env| {
            let all = m.all.active(env, &m.session)?;
            let list = java::list(env, env.elements::<Ref>(all)?.iter(), Ok)?;
            java::slice(env, list)
        })
        .method("areNotificationsEnabled", |m: &M, _: &Env| is_allowed(&m.session))
        .method("areNotificationsEnabledForPackage", |m: &M, _: &Env| is_allowed(&m.session))
        .method(
            "getPackageImportance",
            |m: &M, _: &Env| {
                if is_allowed(&m.session) { IMPORTANCE_DEFAULT } else { 0 }
            },
        )
        .method("createNotificationChannels", |m: &M, env: &Env, _: Ref, slice: Ref| {
            m.all.add_channels(env, slice)
        })
        .method("createNotificationChannelGroups", |m: &M, env: &Env, _: Ref, slice: Ref| {
            m.all.add_groups(env, slice)
        })
        .method("getNotificationChannel", |m: &M, env: &Env, _: Ref, _: i32, _: Ref, id: Option<String>| {
            get(&m.all.channels, env, id)
        })
        .method("getNotificationChannels", |m: &M, env: &Env| list(&m.all.channels, env))
        .method("getNotificationChannelGroup", |m: &M, env: &Env, _: Ref, id: Option<String>| {
            get(&m.all.groups, env, id)
        })
        .method("getNotificationChannelGroups", |m: &M, env: &Env| list(&m.all.groups, env))
        .method("deleteNotificationChannel", |m: &M, _: &Env, _: Ref, id: Option<String>| {
            m.all.channels.lock().retain(|(known, _)| Some(known) != id.as_ref());
        })
        .method("deleteNotificationChannelGroup", |m: &M, _: &Env, _: Ref, id: Option<String>| {
            m.all.groups.lock().retain(|(known, _)| Some(known) != id.as_ref());
        })
        .method("getZenMode", |_: &M, _: &Env| 0)
        .method("isNotificationPolicyAccessGranted", |_: &M, _: &Env| false)
        .method("getInterruptionFilterFromListener", |_: &M, _: &Env| FILTER_ALL)
        .method("areBubblesAllowed", |_: &M, _: &Env| false)
        .method("canUseFullScreenIntent", |_: &M, _: &Env| true)
        .method("enqueueTextToast", |_: &M, env: &Env, _: Ref, token: Ref, text: Ref, duration: i32| {
            toast::show_text(env, token, text, duration)
        })
        .method("enqueueToast", |_: &M, env: &Env, _: Ref, token: Ref, object: Ref, duration: i32| {
            toast::show_view(env, token, object, duration)
        })
        .method("cancelToast", |_: &M, env: &Env, _: Ref, token: Ref| toast::cancel(env, token))
        .method("finishToken", quiet)
        .build(env)
}
