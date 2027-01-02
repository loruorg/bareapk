//! `INotificationManager`: notifications and their channels. The host hears how many there are, and a controller can read
//! them.

mod channels;

use std::sync::{Arc, OnceLock};

use bareapk_control::{Event, NotificationInfo};
use bareapk_vm::{Env, Global, Ref, Thrown, Vm};
use parking_lot::Mutex;

use self::channels::Channels;
use super::app_ops::app_ops;
use super::disturb::disturb;
use super::{Context, alarm, listeners, toast};
use crate::java;
use crate::natives::os::{binder, looper};
use crate::session::{Session, app_user};

/// `NotificationManager.IMPORTANCE_DEFAULT`, `INTERRUPTION_FILTER_ALL`, and the first platform that asks for a permission.
const IMPORTANCE_DEFAULT: i32 = 3;
const FILTER_ALL: i32 = 1;
const ASKS_FROM: i32 = 33;
const PERMISSION: &str = "android.permission.POST_NOTIFICATIONS";

/// `Service.STOP_FOREGROUND_REMOVE`.
const REMOVE: i32 = 1;

const STATUS_BAR: &str = "android/service/notification/StatusBarNotification";

#[derive(Clone)]
struct Posted {
    id: i32,
    tag: Option<String>,
    /// `Notification`.
    object: Arc<Global>,
    time: i64,
}

impl Posted {
    /// `StatusBarNotification`.
    fn for_status_bar(&self, env: &Env, session: &Session) -> Result<Ref, Thrown> {
        let package = env.new_string(session.app.package())?;
        let tag = java::text(env, self.tag.as_deref())?;
        let user: Ref = env.static_field("android/os/UserHandle", "SYSTEM")?;
        let text = "(Ljava/lang/String;Ljava/lang/String;ILjava/lang/String;IILandroid/app/Notification;\
                    Landroid/os/UserHandle;Ljava/lang/String;J)V";
        let (uid, pid) = (app_user(env) as i32, env.vm().os().getpid());
        let object = self.object.get(env);
        let arguments = (package, package, self.id, tag, uid, pid, object, user, Ref::NULL, self.time);
        env.new_object(STATUS_BAR, text, arguments)
    }
}

#[derive(Default)]
pub(crate) struct Notifications {
    posted: Mutex<Vec<Posted>>,
    /// IDs of services in the foreground.
    held: Mutex<Vec<i32>>,
    channels: Channels,
}

#[derive(Default)]
struct Slot(OnceLock<Arc<Notifications>>);

/// The notifications, if the app has used any.
pub(crate) fn of(vm: &Vm) -> Option<Arc<Notifications>> {
    vm.extension::<Slot>().0.get().cloned()
}

/// Takes all notifications away.
pub(crate) fn clear(env: &Env, session: &Session) {
    if let Some(all) = of(env.vm()) {
        all.cancel(env, session, |_| true);
    }
}

fn get_or_make(vm: &Vm) -> Arc<Notifications> {
    vm.extension::<Slot>().0.get_or_init(Arc::default).clone()
}

/// Lets the first process hold a notification for a service of this one, or without the notification give it up.
fn ask_first(env: &Env, id: i32, object: Ref, flags: i32) -> Result<(), Thrown> {
    let manager = super::first_activity_manager(env)?;
    let types = "(Landroid/content/ComponentName;Landroid/os/IBinder;ILandroid/app/Notification;II)V";
    let arguments = (Ref::NULL, Ref::NULL, id, object, flags, 0);
    binder::as_system(env, || env.call(manager, "setServiceForeground", types, arguments))
}

/// Does what [`ask_first`] of another process asks for.
pub(crate) fn of_other(env: &Env, id: i32, object: Ref, flags: i32) -> Result<(), Thrown> {
    if object.is_null() { let_go(env, id, flags & REMOVE != 0) } else { hold(env, id, object) }
}

/// Shows the notification of a service in the foreground. The app cannot remove it while the service holds it.
pub(crate) fn hold(env: &Env, id: i32, object: Ref) -> Result<(), Thrown> {
    if crate::session::session(env).other().is_some() {
        return ask_first(env, id, object, 0);
    }
    let all = get_or_make(env.vm());
    all.held.lock().push(id);
    all.post(env, &crate::session::session(env), None, id, object)
}

/// A service gives its notification up. It goes, or it stays as one of the app.
pub(crate) fn let_go(env: &Env, id: i32, removes: bool) -> Result<(), Thrown> {
    if crate::session::session(env).other().is_some() {
        return ask_first(env, id, Ref::NULL, if removes { REMOVE } else { 0 });
    }
    let Some(all) = of(env.vm()) else { return Ok(()) };
    let is_held = {
        let mut held = all.held.lock();
        if let Some(at) = held.iter().position(|h| *h == id) {
            held.remove(at);
        }
        held.contains(&id)
    };
    if is_held {
        // Another service has it too.
        return Ok(());
    }
    if removes {
        all.cancel(env, &crate::session::session(env), |p| p.id == id && p.tag.is_none());
    } else if let Some(object) = all.object(id, None) {
        let flags: i32 = env.field(object.get(env), "flags")?;
        env.set_field(object.get(env), "flags", flags & !FOREGROUND_SERVICE)?;
    }
    Ok(())
}

/// Hears of each change of the list.
pub(crate) type Watcher = Arc<dyn Fn(&Env) -> Result<(), Thrown> + Send + Sync>;

/// `StatusBarNotification.getKey` of all notifications, the newest first.
pub(crate) fn keys(env: &Env) -> Result<Vec<String>, Thrown> {
    let Some(all) = of(env.vm()) else { return Ok(Vec::new()) };
    let session = crate::session::session(env);
    let posted = all.posted.lock().clone();
    let key = |p: &Posted| {
        let object = p.for_status_bar(env, &session)?;
        Ok(java::string(env, env.call(object, "getKey", "()Ljava/lang/String;", ())?)?.unwrap_or_default())
    };
    posted.iter().rev().map(key).collect()
}

/// Who shows the notifications now.
#[derive(Default)]
struct Watch(Mutex<Option<Watcher>>);

pub(crate) fn on_change(env: &Env, watcher: Option<Watcher>) {
    *env.vm().extension::<Watch>().0.lock() = watcher;
}

/// Tells the one who shows the notifications, on the main thread.
fn tell_watcher(env: &Env) {
    if let (Some(watcher), Some(main)) =
        (env.vm().extension::<Watch>().0.lock().clone(), looper::main(env.vm()))
    {
        main.post(move |env| watcher(env));
    }
}

/// `Notification.FLAG_*`.
const ONGOING: i32 = 0x2;
const AUTO_CANCEL: i32 = 0x10;
const NO_CLEAR: i32 = 0x20;
const FOREGROUND_SERVICE: i32 = 0x40;
const USER_INITIATED_JOB: i32 = 0x8000;
/// The first platform with channels.
const CHANNELS_FROM: i32 = 26;
/// More notifications of an app are not shown.
const MOST: usize = 50;

/// The label of a button of a notification.
fn action_label(env: &Env, action: Ref) -> Result<String, Thrown> {
    Ok(java::string(env, env.field(action, "title")?)?.unwrap_or_default())
}

fn actions(env: &Env, object: Ref) -> Result<Vec<Ref>, Thrown> {
    let all: Ref = env.field(object, "actions")?;
    if all.is_null() { Ok(Vec::new()) } else { Ok(env.elements::<Ref>(all)?.iter().collect()) }
}

fn send(env: &Env, pending: Ref) -> Result<(), Thrown> {
    if pending.is_null() { Ok(()) } else { env.call(pending, "send", "()V", ()) }
}

/// Taps a notification, or one of its buttons. False if there is no such notification or button.
pub(crate) fn act(env: &Env, id: i32, tag: Option<&str>, button: Option<usize>) -> Result<bool, Thrown> {
    let Some(all) = of(env.vm()) else { return Ok(false) };
    let Some(object) = all.object(id, tag) else { return Ok(false) };
    let object = object.get(env);
    if let Some(at) = button {
        let Some(action) = actions(env, object)?.get(at).copied() else { return Ok(false) };
        send(env, env.field(action, "actionIntent")?)?;
        return Ok(true);
    }
    send(env, env.field(object, "contentIntent")?)?;
    if env.field::<i32>(object, "flags")? & AUTO_CANCEL != 0 {
        let session = crate::session::session(env);
        all.cancel(env, &session, |p| p.id == id && p.tag.as_deref() == tag);
    }
    Ok(true)
}

/// The number of the button with a label.
pub(crate) fn find_action(
    env: &Env,
    id: i32,
    tag: Option<&str>,
    label: &str,
) -> Result<Option<usize>, Thrown> {
    let object = of(env.vm()).and_then(|all| all.object(id, tag));
    let Some(object) = object else { return Ok(None) };
    for (at, action) in actions(env, object.get(env))?.into_iter().enumerate() {
        if action_label(env, action)? == label {
            return Ok(Some(at));
        }
    }
    Ok(None)
}

/// Removes a notification for a person. False if it is not there or stays.
pub(crate) fn dismiss(env: &Env, id: i32, tag: Option<&str>) -> Result<bool, Thrown> {
    let Some(all) = of(env.vm()) else { return Ok(false) };
    let Some(object) = all.object(id, tag) else { return Ok(false) };
    let object = object.get(env);
    if env.field::<i32>(object, "flags")? & (ONGOING | NO_CLEAR) != 0 {
        return Ok(false);
    }
    let session = crate::session::session(env);
    all.cancel(env, &session, |p| p.id == id && p.tag.as_deref() == tag);
    send(env, env.field(object, "deleteIntent")?)?;
    Ok(true)
}

type N = Arc<Notifications>;

fn is_allowed(session: &Session) -> bool {
    session.app.manifest.target_sdk < ASKS_FROM || session.app.has_permission(PERMISSION)
}

impl Notifications {
    fn changed(&self, env: &Env, session: &Session) {
        let count = self.posted.lock().len() as u32;
        session.host.event(Event::Notifications { count });
        tell_watcher(env);
    }

    pub fn is_empty(&self) -> bool {
        self.posted.lock().is_empty()
    }

    fn object(&self, id: i32, tag: Option<&str>) -> Option<Arc<Global>> {
        let posted = self.posted.lock();
        posted.iter().find(|p| p.id == id && p.tag.as_deref() == tag).map(|p| p.object.clone())
    }

    fn post(
        &self,
        env: &Env,
        session: &Session,
        tag: Option<String>,
        id: i32,
        object: Ref,
    ) -> Result<(), Thrown> {
        // The buttons of a player need no permission.
        if !is_allowed(session) && !env.call::<bool>(object, "isMediaNotification", "()Z", ())? {
            return Ok(());
        }
        let object: Ref = env.call(object, "clone", "()Landroid/app/Notification;", ())?;
        let is_held = tag.is_none() && self.held.lock().contains(&id);
        if self.refuse(env, session, id, &tag, object, is_held)? {
            return Ok(());
        }
        // Only the system says what belongs to a service or a job.
        let flags = env.field::<i32>(object, "flags")? & !(FOREGROUND_SERVICE | USER_INITIATED_JOB);
        let of_service = if is_held { FOREGROUND_SERVICE | ONGOING } else { 0 };
        env.set_field(object, "flags", flags | of_service)?;
        let time =
            env.vm().os().clock_gettime(bareapk_os::abi::CLOCK_REALTIME).unwrap_or_default() / 1_000_000;
        let new = Posted { id, tag, object: Arc::new(env.global(object)), time };
        let shown = new.for_status_bar(env, session)?;
        let timeout: i64 = env.call(object, "getTimeoutAfter", "()J", ())?;
        if timeout > 0 {
            let own = new.object.clone();
            // A newer one with the same number has a time of its own.
            alarm::after(env, timeout, move |env| {
                let session = crate::session::session(env);
                get_or_make(env.vm()).cancel(env, &session, |p| Arc::ptr_eq(&p.object, &own));
                Ok(())
            });
        }
        {
            let mut posted = self.posted.lock();
            posted.retain(|p| (p.id, &p.tag) != (new.id, &new.tag));
            posted.push(new);
        }
        self.changed(env, session);
        listeners::tell(env, shown, false)
    }

    /// If a notification is not shown. The log says why.
    fn refuse(
        &self,
        env: &Env,
        session: &Session,
        id: i32,
        tag: &Option<String>,
        object: Ref,
        is_held: bool,
    ) -> Result<bool, Thrown> {
        let channel = java::string(env, env.call(object, "getChannelId", "()Ljava/lang/String;", ())?)?;
        let knows_channels = session.app.manifest.target_sdk >= CHANNELS_FROM;
        let mut why = if knows_channels { self.channels.refusal(env, channel.as_deref())? } else { None };
        let is_new = self.object(id, tag.as_deref()).is_none();
        if is_new && !is_held && self.posted.lock().len() >= MOST {
            why = Some("Package has already posted or enqueued 50 notifications. Not showing more");
        }
        let Some(why) = why else { return Ok(false) };
        let text = format!(
            "{why} for pkg={}, channelId={}, id={id}, tag={}",
            session.app.package(),
            channel.as_deref().unwrap_or("null"),
            tag.as_deref().unwrap_or("null")
        );
        session.log_error("NotificationService", &text);
        Ok(true)
    }

    /// Removes the notifications of channels that are gone.
    fn cancel_channels(&self, env: &Env, session: &Session, gone: &[String]) -> Result<(), Thrown> {
        let posted = self.posted.lock().clone();
        let mut lost = Vec::new();
        for one in posted {
            let channel = env.call(one.object.get(env), "getChannelId", "()Ljava/lang/String;", ())?;
            if java::string(env, channel)?.is_some_and(|id| gone.contains(&id)) {
                lost.push(one.object);
            }
        }
        self.cancel_own(env, session, |p| lost.iter().any(|one| Arc::ptr_eq(one, &p.object)));
        Ok(())
    }

    fn cancel(&self, env: &Env, session: &Session, which: impl Fn(&Posted) -> bool) {
        let gone: Vec<Posted> = {
            let mut posted = self.posted.lock();
            let (gone, stay) = posted.drain(..).partition(|p| which(p));
            *posted = stay;
            gone
        };
        if gone.is_empty() {
            return;
        }
        self.changed(env, session);
        for one in gone {
            // An error of a listener is not one of the app that takes its notification back.
            env.ignore(one.for_status_bar(env, session).and_then(|n| listeners::tell(env, n, true)));
        }
    }

    /// What the app removes. It cannot remove that of a service in the foreground.
    fn cancel_own(&self, env: &Env, session: &Session, which: impl Fn(&Posted) -> bool) {
        let held = self.held.lock().clone();
        self.cancel(env, session, |p| which(p) && !(p.tag.is_none() && held.contains(&p.id)));
    }

    /// An array of `StatusBarNotification`.
    fn active(&self, env: &Env, session: &Session) -> Result<Ref, Thrown> {
        let posted = self.posted.lock().clone();
        java::array(env, STATUS_BAR, posted, |p| p.for_status_bar(env, session))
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
                actions: actions(env, object)?
                    .into_iter()
                    .map(|a| action_label(env, a))
                    .collect::<Result<_, _>>()?,
                ongoing: env.field::<i32>(object, "flags")? & (ONGOING | NO_CLEAR) != 0,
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

impl Manager {
    /// A listener dismisses notifications, all of them when it names none.
    fn dismiss_keys(&self, env: &Env, wanted: Ref) -> Result<(), Thrown> {
        let mut names = Vec::new();
        if !wanted.is_null() {
            for name in env.elements::<Ref>(wanted)?.iter() {
                names.extend(java::string(env, name)?);
            }
        }
        // The keys have the newest first.
        let keys: Vec<String> = keys(env)?.into_iter().rev().collect();
        let posted = self.all.posted.lock().clone();
        for (one, key) in posted.iter().zip(keys) {
            if wanted.is_null() || names.contains(&key) {
                dismiss(env, one.id, one.tag.as_deref())?;
            }
        }
        Ok(())
    }
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type M = Manager;
    let all = get_or_make(env.vm());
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
            |m: &M, env: &Env, _: Ref, _: Ref, tag: Option<String>, id: i32| {
                m.all.cancel_own(env, &m.session, |p| p.id == id && p.tag == tag);
            },
        )
        .method("cancelAllNotifications", |m: &M, env: &Env| m.all.cancel_own(env, &m.session, |_| true))
        .method("getActiveNotifications", |m: &M, env: &Env| m.all.active(env, &m.session))
        .method("getActiveNotificationsWithAttribution", |m: &M, env: &Env| m.all.active(env, &m.session))
        .method("getActiveNotificationsFromListener", |m: &M, env: &Env| {
            let all = m.all.active(env, &m.session)?;
            let list = java::list(env, env.elements::<Ref>(all)?.iter(), Ok)?;
            java::slice(env, list)
        })
        .method("cancelNotificationsFromListener", |m: &M, env: &Env, _: Ref, keys: Ref| {
            m.dismiss_keys(env, keys)
        })
        .method("isNotificationListenerAccessGranted", |_: &M, env: &Env, name: Ref| {
            listeners::is_granted(env, name)
        })
        .method("getEnabledNotificationListeners", |m: &M, env: &Env| {
            let all = listeners::listeners(env);
            let on = all.components().filter(|c| all.is_on(env, &c.name));
            java::list(env, on, |c| {
                let name = (env.new_string(m.session.app.package())?, env.new_string(&c.name)?);
                env.new_object(
                    "android/content/ComponentName",
                    "(Ljava/lang/String;Ljava/lang/String;)V",
                    name,
                )
            })
        })
        .method("getEnabledNotificationListenerPackages", |m: &M, env: &Env| {
            let on = listeners::listeners(env).has_any(env);
            java::list(env, on.then_some(()), |()| env.new_string(m.session.app.package()))
        })
        .method("requestBindListener", |_: &M, env: &Env| listeners::start(env))
        .method("setNotificationsShownFromListener", quiet)
        .method("setOnNotificationPostedTrimFromListener", quiet)
        .method("getHintsFromListener", |_: &M, _: &Env| 0)
        .method("getInterruptionFilterFromListener", |_: &M, _: &Env| FILTER_ALL)
        .method("getAppActiveNotifications", |m: &M, env: &Env| {
            let all = m.all.active(env, &m.session)?;
            let list = java::list(env, env.elements::<Ref>(all)?.iter(), Ok)?;
            java::slice(env, list)
        })
        .method("isPackagePaused", |_: &M, _: &Env| false)
        .method("areNotificationsEnabled", |m: &M, _: &Env| is_allowed(&m.session))
        .method("areNotificationsEnabledForPackage", |m: &M, _: &Env| is_allowed(&m.session))
        .method(
            "getPackageImportance",
            |m: &M, _: &Env| {
                if is_allowed(&m.session) { IMPORTANCE_DEFAULT } else { 0 }
            },
        )
        .method("createNotificationChannels", |m: &M, env: &Env, _: Ref, slice: Ref| {
            m.all.channels.add(env, slice, disturb(env).is_allowed())
        })
        .method("createNotificationChannelGroups", |m: &M, env: &Env, _: Ref, slice: Ref| {
            m.all.channels.add_groups(env, slice)
        })
        .method("getNotificationChannel", |m: &M, env: &Env, _: Ref, _: i32, _: Ref, id: Option<String>| {
            m.all.channels.get(env, id)
        })
        // A channel for one conversation exists only when the app has made it, and the one for all stands for it.
        .method(
            "getConversationNotificationChannel",
            |m: &M,
             env: &Env,
             _package: Ref,
             _user: i32,
             _target: Ref,
             id: Option<String>,
             _parent: bool,
             _talk: Ref| m.all.channels.get(env, id),
        )
        .method("getNotificationChannels", |m: &M, env: &Env| m.all.channels.list(env))
        .method("getNotificationChannelGroup", |m: &M, env: &Env, _: Ref, id: Option<String>| {
            m.all.channels.get_group(env, id)
        })
        .method("getNotificationChannelGroups", |m: &M, env: &Env| m.all.channels.list_groups(env))
        .method("deleteNotificationChannel", |m: &M, env: &Env, _: Ref, id: Option<String>| {
            let id = id.unwrap_or_default();
            let is_gone = m.all.channels.delete(env, &id)?;
            if is_gone { m.all.cancel_channels(env, &m.session, &[id]) } else { Ok(()) }
        })
        .method("deleteNotificationChannelGroup", |m: &M, env: &Env, _: Ref, id: Option<String>| {
            let gone = m.all.channels.delete_group(env, &id.unwrap_or_default())?;
            m.all.cancel_channels(env, &m.session, &gone)
        })
        .method("getZenMode", |_: &M, env: &Env| disturb(env).mode())
        .method("isNotificationPolicyAccessGranted", |_: &M, env: &Env| disturb(env).is_allowed())
        .method("isNotificationPolicyAccessGrantedForPackage", |m: &M, env: &Env, package: String| {
            package == m.session.app.package() && disturb(env).is_allowed()
        })
        .method("setInterruptionFilter", |_: &M, env: &Env, _: Ref, filter: i32| {
            disturb(env).set_filter(env, filter)
        })
        .method("getNotificationPolicy", |_: &M, env: &Env| disturb(env).policy(env, true))
        .method("getConsolidatedNotificationPolicy", |_: &M, env: &Env| disturb(env).policy(env, false))
        .method("setNotificationPolicy", |_: &M, env: &Env, _: Ref, policy: Ref| {
            disturb(env).set_policy(env, policy)
        })
        .method("getZenRules", |_: &M, env: &Env| disturb(env).rules(env))
        .method("getAutomaticZenRule", |_: &M, env: &Env, id: String| disturb(env).rule(env, &id))
        .method("addAutomaticZenRule", |_: &M, env: &Env, rule: Ref| disturb(env).add_rule(env, rule))
        .method("updateAutomaticZenRule", |_: &M, env: &Env, id: String, rule: Ref| {
            disturb(env).update_rule(env, &id, rule)
        })
        .method("removeAutomaticZenRule", |_: &M, env: &Env, id: String| {
            disturb(env).remove_rules(env, Some(&id))
        })
        .method("removeAutomaticZenRules", |_: &M, env: &Env| disturb(env).remove_rules(env, None))
        .method("setAutomaticZenRuleState", |_: &M, env: &Env, id: String, condition: Ref| {
            disturb(env).set_applies(env, &id, condition)
        })
        .method("areBubblesAllowed", |_: &M, _: &Env| false)
        .method("canUseFullScreenIntent", |m: &M, env: &Env| {
            let may = m.session.may("android.permission.USE_FULL_SCREEN_INTENT");
            Ok::<_, Thrown>(may && app_ops(env).allows(env, "android:use_full_screen_intent")?)
        })
        .method(
            "enqueueTextToast",
            |_: &M,
             env: &Env,
             package: String,
             token: Ref,
             text: Ref,
             duration: i32,
             _for_screen: bool,
             _display: i32,
             listener: Ref| { toast::show_text(env, package, token, text, duration, listener) },
        )
        .method(
            "enqueueToast",
            |_: &M, env: &Env, package: String, token: Ref, object: Ref, duration: i32| {
                toast::show_view(env, package, token, object, duration)
            },
        )
        .method("cancelToast", |_: &M, env: &Env, _: Ref, token: Ref| toast::cancel(env, token))
        .method("finishToken", quiet)
        .build(env)
}
