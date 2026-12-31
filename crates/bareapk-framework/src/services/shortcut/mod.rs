//! `IShortcutService`: what the app offers to open from outside, such as a new message or one chat. A phone shows it when a
//! person presses the icon of the app. Here the host gets the list, for a menu of its dock or task bar.

mod host;
mod manifest;
mod order;
mod saved;

use std::sync::{Arc, OnceLock};

use bareapk_control::Event;
use bareapk_vm::{Env, Global, Ref, Thrown, Vm};
use parking_lot::Mutex;

use self::order::Place;
use self::saved::Picture;
use super::Context;
use crate::app::InstalledApp;
use crate::java;
use crate::session::{Session, session};

pub(crate) use host::{icon, infos, open};
pub(crate) use saved::{save, save_later};

const INFO: &str = "android/content/pm/ShortcutInfo";
/// Most shortcuts of one activity, and most changes of an app in the background between two resets, as on a phone.
const MOST: usize = 15;
const MOST_CALLS: i32 = 10;
/// Pixels of the largest icon.
const LARGEST_ICON: i32 = 192;

/// `ShortcutInfo.FLAG_*`.
const FLAG_DYNAMIC: i32 = 1 << 0;
const FLAG_HAS_ICON_RES: i32 = 1 << 2;
const FLAG_MANIFEST: i32 = 1 << 5;
const FLAG_IMMUTABLE: i32 = 1 << 8;
const FLAG_LONG_LIVED: i32 = 1 << 13;
/// `ShortcutManager.FLAG_MATCH_*`.
const MATCH_MANIFEST: i32 = 1 << 0;
const MATCH_DYNAMIC: i32 = 1 << 1;
/// `ShortcutInfo.CLONE_REMOVE_ICON` and `CLONE_REMOVE_FOR_CREATOR`.
const WITHOUT_ICON: i32 = 1 << 0;
const FOR_CREATOR: i32 = 1 << 0 | 1 << 3;
/// `Icon.TYPE_RESOURCE`.
const ICON_RESOURCE: i32 = 2;

#[derive(Clone)]
struct Shortcut {
    id: String,
    /// Class of the activity whose icon shows it.
    activity: String,
    /// It is in the manifest, so the app cannot change it.
    is_fixed: bool,
    place: Place,
    /// `ShortcutInfo`, without its icon.
    info: Arc<Global>,
    icon: Picture,
}

/// The shortcuts of a package.
struct List {
    package: String,
    items: Vec<Shortcut>,
}

#[derive(Default)]
struct State {
    lists: Vec<List>,
    /// What the file does not have yet.
    is_changed: bool,
}

pub(crate) struct Shortcuts {
    session: Arc<Session>,
    state: Mutex<State>,
    /// Held by whoever makes the file, so the end of the process waits for the newest one.
    file: Mutex<()>,
}

type S = Arc<Shortcuts>;

#[derive(Default)]
struct Slot(OnceLock<S>);

pub(crate) fn shortcuts(env: &Env) -> S {
    let make =
        || Arc::new(Shortcuts { session: session(env), state: Mutex::default(), file: Mutex::default() });
    env.vm().extension::<Slot>().0.get_or_init(make).clone()
}

/// The shortcuts, if somebody has asked for them.
fn known(vm: &Vm) -> Option<S> {
    vm.known_extension::<Slot>()?.0.get().cloned()
}

/// What an app does with a list of shortcuts.
#[derive(Clone, Copy, PartialEq)]
enum Change {
    Set,
    Add,
    Update,
}

/// A shortcut as the app gave it.
struct Given {
    id: String,
    /// None in an update that does not change it.
    activity: Option<String>,
    /// `ShortcutInfo.getRank`.
    rank: i32,
    info: Arc<Global>,
    icon: Option<Arc<Global>>,
}

fn text(env: &Env, object: Ref, getter: &str) -> Result<Option<String>, Thrown> {
    java::string(env, env.call(object, getter, "()Ljava/lang/String;", ())?)
}

fn clone(env: &Env, info: Ref, flags: i32) -> Result<Ref, Thrown> {
    env.call(info, "clone", "(I)Landroid/content/pm/ShortcutInfo;", (flags,))
}

fn add_flags(env: &Env, info: Ref, flags: i32) -> Result<(), Thrown> {
    env.call(info, "addFlags", "(I)V", (flags,))
}

/// A context with the resources of a package.
fn context_of(env: &Env, package: &str) -> Result<Ref, Thrown> {
    const THREAD: &str = "android/app/ActivityThread";
    let thread: Ref =
        env.call_static(THREAD, "currentActivityThread", "()Landroid/app/ActivityThread;", ())?;
    let system: Ref = env.call(thread, "getSystemContext", "()Landroid/app/ContextImpl;", ())?;
    let types = "(Ljava/lang/String;I)Landroid/content/Context;";
    env.call(system, "createPackageContext", types, (env.new_string(package)?, 0))
}

/// Puts the texts of the present language into a shortcut that has them as resources.
fn read_texts(env: &Env, package: &str, info: Ref) -> Result<(), Thrown> {
    if env.call::<bool>(info, "hasStringResources", "()Z", ())? {
        let context = context_of(env, package)?;
        let resources: Ref = env.call(context, "getResources", "()Landroid/content/res/Resources;", ())?;
        env.call::<()>(info, "resolveResourceStrings", "(Landroid/content/res/Resources;)V", (resources,))?;
    }
    Ok(())
}

impl Shortcuts {
    fn app(&self, env: &Env, package: &str) -> Result<Arc<InstalledApp>, Thrown> {
        let known = self.session.package(package);
        known.ok_or_else(|| env.throw("java/lang/SecurityException", "Calling package name mismatch"))
    }

    /// The shortcuts of a package. The first call reads its manifest and the file of the profile.
    fn list(&self, env: &Env, package: &str) -> Result<Vec<Shortcut>, Thrown> {
        let find = |state: &State| state.lists.iter().find(|l| l.package == package).map(|l| l.items.clone());
        if let Some(items) = find(&self.state.lock()) {
            return Ok(items);
        }
        let app = self.app(env, package)?;
        let mut items = manifest::read(env, &self.session, &app)?;
        let mut kept = saved::read(env, &self.session, package);
        // A new version of the app can have one of them in its manifest.
        kept.retain(|k| !items.iter().any(|i| i.id == k.id));
        items.append(&mut kept);
        let mut state = self.state.lock();
        // Another thread can have been faster.
        if let Some(items) = find(&state) {
            return Ok(items);
        }
        state.lists.push(List { package: package.to_owned(), items: items.clone() });
        Ok(items)
    }

    /// Puts the shortcuts of each activity in order, keeps the list and tells the host.
    fn keep(&self, env: &Env, package: &str, mut items: Vec<Shortcut>) -> Result<(), Thrown> {
        order::settle(&mut items);
        let now: i64 = env.call_static("java/lang/System", "currentTimeMillis", "()J", ())?;
        for item in items.iter().filter(|i| !i.is_fixed) {
            let info = item.info.get(env);
            if env.call::<i32>(info, "getRank", "()I", ())? != item.place.rank {
                env.call::<()>(info, "setRank", "(I)V", (item.place.rank,))?;
                env.call::<()>(info, "setTimestamp", "(J)V", (now,))?;
            }
        }
        let count = items.len() as u32;
        {
            let mut state = self.state.lock();
            state.is_changed = true;
            match state.lists.iter_mut().find(|l| l.package == package) {
                Some(list) => list.items = items,
                None => state.lists.push(List { package: package.to_owned(), items }),
            }
        }
        if package == self.session.app.package() {
            self.session.host.event(Event::Shortcuts { count });
        }
        Ok(())
    }

    /// Checks a shortcut of the app as a phone does, and copies it.
    fn read(&self, env: &Env, app: &InstalledApp, given: Ref, change: Change) -> Result<Given, Thrown> {
        const NAME: &str = "Landroid/content/ComponentName;";
        if given.is_null() {
            return Err(env.throw("java/lang/NullPointerException", "Null shortcut detected"));
        }
        let info = clone(env, given, 0)?;
        let named: Ref = env.call(info, "getActivity", &format!("(){NAME}"), ())?;
        let activity = if !named.is_null() {
            let class = text(env, named, "getClassName")?.unwrap_or_default();
            let (name, own) = (text(env, named, "toString")?.unwrap_or_default(), app.package());
            let mut mains = app.manifest.activities.iter().filter(|a| a.is_launcher() && app.is_enabled(a));
            let fault = if text(env, named, "getPackageName")?.as_deref() != Some(own) {
                Some(format!("does not belong to package {own}"))
            } else if !mains.any(|a| a.name == class) {
                Some("is not main activity".to_owned())
            } else {
                None
            };
            if let Some(fault) = fault {
                return Err(env.throw_state(&format!("Cannot publish shortcut: activity {name} {fault}")));
            }
            Some(class)
        } else if change != Change::Update
            && let Some(main) = app.manifest.main_activity()
        {
            let types = "(Ljava/lang/String;Ljava/lang/String;)V";
            let names = (env.new_string(app.package())?, env.new_string(&main.name)?);
            let name = env.new_object("android/content/ComponentName", types, names)?;
            env.call::<()>(info, "setActivity", &format!("({NAME})V"), (name,))?;
            Some(main.name.clone())
        } else {
            None
        };
        if change != Change::Update {
            env.call::<()>(info, "enforceMandatoryFields", "(Z)V", (false,))?;
            if activity.is_none() {
                return Err(env.throw_state("Cannot publish shortcut: target activity is not set"));
            }
        }
        let icon: Ref = env.call(info, "getIcon", "()Landroid/graphics/drawable/Icon;", ())?;
        if !icon.is_null() {
            let types = "(Landroid/graphics/drawable/Icon;)Landroid/graphics/drawable/Icon;";
            env.call_static::<Ref>(INFO, "validateIcon", types, (icon,))?;
        }
        let flags: i32 = env.call(info, "getFlags", "()I", ())?;
        env.call::<()>(info, "replaceFlags", "(I)V", (flags & FLAG_LONG_LIVED,))?;
        if !icon.is_null() && env.call::<i32>(icon, "getType", "()I", ())? == ICON_RESOURCE {
            let number: i32 = env.call(icon, "getResId", "()I", ())?;
            env.call::<()>(info, "setIconResourceId", "(I)V", (number,))?;
            add_flags(env, info, FLAG_HAS_ICON_RES)?;
        }
        Ok(Given {
            id: text(env, info, "getId")?.unwrap_or_default(),
            activity,
            rank: env.call(info, "getRank", "()I", ())?,
            icon: icon.non_null().map(|icon| Arc::new(env.global(icon))),
            info: Arc::new(env.global(info)),
        })
    }

    fn check_free(env: &Env, items: &[Shortcut], id: &str) -> Result<(), Thrown> {
        if items.iter().any(|i| i.is_fixed && i.id == id) {
            let text = format!("Manifest shortcut ID={id} may not be manipulated via APIs");
            return Err(env.throw_argument(&text));
        }
        Ok(())
    }

    /// `setDynamicShortcuts`, `addDynamicShortcuts` and `updateShortcuts`.
    fn change(&self, env: &Env, package: &str, given: Ref, change: Change) -> Result<bool, Thrown> {
        let app = self.app(env, package)?;
        let mut items = self.list(env, package)?;
        let list: Ref = env.call(given, "getList", "()Ljava/util/List;", ())?;
        let mut new = Vec::new();
        java::for_each(env, list, |info| {
            let given = self.read(env, &app, info, change)?;
            Self::check_free(env, &items, &given.id)?;
            new.push(given);
            Ok(())
        })?;
        if change == Change::Set {
            items.retain(|i| i.is_fixed);
        }
        for (at, given) in new.into_iter().enumerate() {
            let old = items.iter().position(|i| i.id == given.id);
            if change == Change::Update {
                if let Some(old) = old {
                    update(env, &mut items[old], given, at)?;
                }
                continue;
            }
            if let Some(old) = old {
                items.remove(old);
            }
            items.push(publish(env, given, at)?);
        }
        if items.iter().any(|i| items.iter().filter(|o| o.activity == i.activity).count() > MOST) {
            return Err(env.throw_argument("Max number of dynamic shortcuts exceeded"));
        }
        self.keep(env, package, items).map(|()| true)
    }

    /// `pushDynamicShortcut`: a new shortcut that takes the place of the last one when there are too many.
    fn push(&self, env: &Env, package: &str, given: Ref) -> Result<(), Thrown> {
        let app = self.app(env, package)?;
        let mut items = self.list(env, package)?;
        let mut given = self.read(env, &app, given, Change::Add)?;
        Self::check_free(env, &items, &given.id)?;
        if !Place::is_rank(given.rank) {
            given.rank = 0;
        }
        items.retain(|i| i.id != given.id);
        let new = publish(env, given, 0)?;
        if items.iter().filter(|i| i.activity == new.activity).count() >= MOST {
            let own = items.iter().enumerate().filter(|(_, i)| !i.is_fixed && i.activity == new.activity);
            let Some((last, _)) = own.max_by_key(|(_, i)| i.place.rank) else { return Ok(()) };
            items.remove(last);
        }
        items.push(new);
        self.keep(env, package, items)
    }

    /// `removeDynamicShortcuts` and those that do the same on a device where nobody can pin a shortcut. None removes all.
    fn remove(&self, env: &Env, package: &str, ids: Option<Ref>) -> Result<(), Thrown> {
        let mut items = self.list(env, package)?;
        let before = items.len();
        match ids {
            None => items.retain(|i| i.is_fixed),
            Some(ids) => {
                let mut gone = Vec::new();
                java::for_each(env, ids, |id| {
                    gone.push(env.string(id)?);
                    Ok(())
                })?;
                gone.iter().try_for_each(|id| Self::check_free(env, &items, id))?;
                items.retain(|i| !gone.contains(&i.id));
            }
        }
        if items.len() == before { Ok(()) } else { self.keep(env, package, items) }
    }

    fn get(&self, env: &Env, package: &str, wanted: i32) -> Result<Ref, Thrown> {
        let flag = |i: &Shortcut| if i.is_fixed { MATCH_MANIFEST } else { MATCH_DYNAMIC };
        let items = self.list(env, package)?;
        let list = java::list(env, items.iter().filter(|i| wanted & flag(i) != 0), |item| {
            let info = item.info.get(env);
            read_texts(env, package, info)?;
            let copy = clone(env, info, FOR_CREATOR)?;
            env.call::<()>(copy, "setReturnedByServer", "()V", ())?;
            Ok(copy)
        })?;
        java::slice(env, list)
    }
}

/// A new dynamic shortcut. `at` is its number in the call of the app.
fn publish(env: &Env, given: Given, at: usize) -> Result<Shortcut, Thrown> {
    let info = clone(env, given.info.get(env), WITHOUT_ICON)?;
    add_flags(env, info, FLAG_DYNAMIC)?;
    Ok(Shortcut {
        id: given.id,
        activity: given.activity.unwrap_or_default(),
        is_fixed: false,
        place: Place::new(given.rank, at),
        info: Arc::new(env.global(info)),
        icon: given.icon.map_or(Picture::None, Picture::Object),
    })
}

/// Changes what the app has set in `given`.
fn update(env: &Env, old: &mut Shortcut, given: Given, at: usize) -> Result<(), Thrown> {
    let info = old.info.get(env);
    let types = "(Landroid/content/pm/ShortcutInfo;)V";
    env.call::<()>(info, "copyNonNullFieldsFrom", types, (given.info.get(env),))?;
    old.info = Arc::new(env.global(clone(env, info, WITHOUT_ICON)?));
    if let Some(icon) = given.icon {
        old.icon = Picture::Object(icon);
    }
    if let Some(activity) = given.activity {
        old.activity = activity;
    }
    if Place::is_rank(given.rank) {
        old.place = Place::new(given.rank, at);
    }
    Ok(())
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    context
        .service(shortcuts(env))
        .method("setDynamicShortcuts", |s: &S, env: &Env, package: String, list: Ref| {
            s.change(env, &package, list, Change::Set)
        })
        .method("addDynamicShortcuts", |s: &S, env: &Env, package: String, list: Ref| {
            s.change(env, &package, list, Change::Add)
        })
        .method("updateShortcuts", |s: &S, env: &Env, package: String, list: Ref| {
            s.change(env, &package, list, Change::Update)
        })
        .method("pushDynamicShortcut", |s: &S, env: &Env, package: String, info: Ref| {
            s.push(env, &package, info)
        })
        .method("removeDynamicShortcuts", |s: &S, env: &Env, package: String, ids: Ref| {
            s.remove(env, &package, Some(ids))
        })
        .method("removeLongLivedShortcuts", |s: &S, env: &Env, package: String, ids: Ref| {
            s.remove(env, &package, Some(ids))
        })
        .method("disableShortcuts", |s: &S, env: &Env, package: String, ids: Ref| {
            s.remove(env, &package, Some(ids))
        })
        .method("removeAllDynamicShortcuts", |s: &S, env: &Env, package: String| {
            s.remove(env, &package, None)
        })
        .method("getShortcuts", |s: &S, env: &Env, package: String, wanted: i32| s.get(env, &package, wanted))
        // Only a pinned shortcut can be there and disabled.
        .method("enableShortcuts", |_: &S, _: &Env| {})
        // Launchers order their proposals with it.
        .method("reportShortcutUsed", |_: &S, _: &Env| {})
        .method("onApplicationActive", |_: &S, _: &Env| {})
        .method("getMaxShortcutCountPerActivity", |_: &S, _: &Env| MOST as i32)
        .method("getRemainingCallCount", |_: &S, _: &Env| MOST_CALLS)
        .method("getRateLimitResetTime", |_: &S, env: &Env| {
            // Nothing is ever limited, so each moment is one.
            env.call_static::<i64>("java/lang/System", "currentTimeMillis", "()J", ())
        })
        .method("getIconMaxDimensions", |_: &S, _: &Env| LARGEST_ICON)
        .method("isRequestPinItemSupported", |_: &S, _: &Env| false)
        // No other app shares with this one.
        .method("hasShareTargets", |_: &S, _: &Env| false)
        .method("getShareTargets", |_: &S, env: &Env| java::empty_slice(env))
        .build(env)
}
