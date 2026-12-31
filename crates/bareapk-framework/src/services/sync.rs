//! Sync adapters: services of the app that bring the data of an account up to date, and the rules for when they run.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::UNIX_EPOCH;

use bareapk_vm::{Env, Global, Ref, Thrown, Value};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use super::bound::{self, Bound};
use super::{alarm, tag};
use crate::callback::callback;
use crate::java;
use crate::natives::os::binder;
use crate::session::Session;

const ACTION: &str = "android.content.SyncAdapter";
const FILE: &str = "sync.json";
/// `ContentResolver.SYNC_OBSERVER_TYPE_*`.
const SETTINGS: i32 = 1;
const ACTIVE: i32 = 4;
const STATUS: i32 = 8;
/// The shortest time between two runs of a periodic sync, in seconds.
const SHORTEST: i64 = 15 * 60;
/// How long the system collects local changes before it sends them, in milliseconds.
const COLLECT: i64 = 30_000;
/// The first wait after an error that may go away, and the longest one, in milliseconds.
const FIRST_RETRY: i64 = 30_000;
const LONGEST_RETRY: i64 = 3_600_000;
/// The wait after a request that came while the thread of the last run still ended, in milliseconds.
const BUSY: i64 = 10_000;

/// What the XML file of a sync adapter says.
struct Adapter {
    class: String,
    authority: String,
    kind: String,
    visible: bool,
    uploads: bool,
    /// It needs no first run that sets it up.
    always: bool,
    parallel: bool,
    settings: Option<String>,
}

/// An account and one kind of its data.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
struct Pair {
    name: String,
    kind: String,
    authority: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Rule {
    pair: Pair,
    /// Below 0 until somebody says it.
    syncable: i32,
    automatic: bool,
    periods: Vec<Period>,
    /// When it last came to a good end, in milliseconds.
    done: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Period {
    seconds: i64,
    /// A `Bundle` as a parcel.
    extras: Vec<u8>,
    /// When it last ran, in milliseconds.
    last: i64,
}

#[derive(Debug, Serialize, Deserialize)]
struct Saved {
    master: bool,
    rules: Vec<Rule>,
}

impl Default for Saved {
    fn default() -> Self {
        Self { master: true, rules: Vec::new() }
    }
}

struct Run {
    pair: Pair,
    since: i64,
    extras: Arc<Global>,
    /// `ISyncContext`.
    context: Arc<Global>,
    /// `ISyncAdapter`, once the service is there.
    adapter: Option<Arc<Global>>,
    bound: Option<Bound>,
    /// Extras of a request that came while this one ran.
    next: Option<Arc<Global>>,
}

pub(super) struct Syncs {
    session: Arc<Session>,
    file: PathBuf,
    adapters: OnceLock<Vec<Adapter>>,
    saved: Mutex<Saved>,
    runs: Mutex<Vec<Run>>,
    /// Mask and `ISyncStatusObserver`.
    observers: Mutex<Vec<(i32, Arc<Global>)>>,
    /// Waits after errors.
    waits: Mutex<HashMap<Pair, i64>>,
    /// Authorities with local changes that wait to be sent.
    collecting: Mutex<HashSet<String>>,
    /// Counts changes of periodic syncs. Alarms of an older plan do nothing.
    plan: Mutex<HashMap<Pair, u64>>,
}

fn now() -> i64 {
    UNIX_EPOCH.elapsed().map_or(0, |t| t.as_millis() as i64)
}

fn new_bundle(env: &Env) -> Result<Ref, Thrown> {
    env.new_object("android/os/Bundle", "()V", ())
}

fn flag(env: &Env, bundle: Ref, name: &str) -> Result<bool, Thrown> {
    env.call(bundle, "getBoolean", "(Ljava/lang/String;)Z", (env.new_string(name)?,))
}

fn with_flag(env: &Env, bundle: Ref, name: &str) -> Result<Ref, Thrown> {
    let out = env.new_object("android/os/Bundle", "(Landroid/os/Bundle;)V", (bundle,))?;
    env.call::<()>(out, "putBoolean", "(Ljava/lang/String;Z)V", (env.new_string(name)?, true))?;
    Ok(out)
}

impl Pair {
    fn read(env: &Env, account: Ref, authority: &str) -> Result<Self, Thrown> {
        let part = |name: &str| java::text_field(env, account, name).map(Option::unwrap_or_default);
        Ok(Self { name: part("name")?, kind: part("type")?, authority: authority.to_owned() })
    }

    fn account(&self, env: &Env) -> Result<Ref, Thrown> {
        let names = (env.new_string(&self.name)?, env.new_string(&self.kind)?);
        env.new_object("android/accounts/Account", "(Ljava/lang/String;Ljava/lang/String;)V", names)
    }
}

impl Saved {
    fn rule(&mut self, pair: &Pair) -> &mut Rule {
        let at = self.rules.iter().position(|r| r.pair == *pair).unwrap_or_else(|| {
            let new =
                Rule { pair: pair.clone(), syncable: -1, automatic: false, periods: Vec::new(), done: 0 };
            self.rules.push(new);
            self.rules.len() - 1
        });
        &mut self.rules[at]
    }
}

/// `ContentResolver.SYNC_EXTRAS_INITIALIZE`.
const INITIALIZE: &str = "initialize";

/// The one of the runtime, once its service exists.
#[derive(Default)]
struct Slot(OnceLock<Arc<Syncs>>);

/// The adapters for accounts, or None for an app that has no adapter.
fn of_app(env: &Env) -> Result<Option<Arc<Syncs>>, Thrown> {
    let session = crate::session::session(env);
    if bound::components(&session, ACTION).next().is_none() {
        return Ok(None);
    }
    super::find(env, "content")?;
    Ok(env.vm().extension::<Slot>().0.get().cloned())
}

/// Sets up the adapters for a new account. That needs no permission of a person, as on a phone.
pub(super) fn account_added(env: &Env, name: &str, kind: &str) -> Result<(), Thrown> {
    let Some(syncs) = of_app(env)? else { return Ok(()) };
    for adapter in syncs.adapters(env)?.iter().filter(|a| a.kind == kind && !a.always) {
        let pair = Pair { name: name.into(), kind: kind.into(), authority: adapter.authority.clone() };
        if syncs.look(&pair, |rule| rule.syncable).unwrap_or(-1) < 0 {
            let extras = with_flag(env, new_bundle(env)?, INITIALIZE)?;
            syncs.run(env, adapter, pair, extras, None)?;
        }
    }
    Ok(())
}

/// Forgets what was set for an account that is gone. One with the same name starts from the beginning.
pub(super) fn account_removed(env: &Env, name: &str, kind: &str) -> Result<(), Thrown> {
    if let Some(syncs) = of_app(env)? {
        syncs.change(|saved| saved.rules.retain(|rule| rule.pair.name != name || rule.pair.kind != kind));
    }
    Ok(())
}

impl Syncs {
    pub fn new(env: &Env, session: &Arc<Session>) -> Result<Arc<Self>, Thrown> {
        let file = session.options.profile.join(FILE);
        let text = std::fs::read(&file).ok();
        let saved: Saved = text.and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default();
        let pairs: Vec<Pair> =
            saved.rules.iter().filter(|r| !r.periods.is_empty()).map(|r| r.pair.clone()).collect();
        let new = Arc::new(Self {
            session: session.clone(),
            file,
            adapters: OnceLock::new(),
            saved: Mutex::new(saved),
            runs: Mutex::default(),
            observers: Mutex::default(),
            waits: Mutex::default(),
            collecting: Mutex::default(),
            plan: Mutex::default(),
        });
        pairs.iter().for_each(|pair| new.plan(env, pair));
        // The service is made once for each runtime.
        let _ = env.vm().extension::<Slot>().0.set(new.clone());
        Ok(new)
    }

    fn change<R>(&self, change: impl FnOnce(&mut Saved) -> R) -> R {
        let mut saved = self.saved.lock();
        let out = change(&mut saved);
        // A profile that cannot be written loses this only at its next start.
        if let Ok(text) = serde_json::to_vec(&*saved) {
            let _ = std::fs::write(&self.file, text);
        }
        out
    }

    fn look<R>(&self, pair: &Pair, look: impl FnOnce(&Rule) -> R) -> Option<R> {
        self.saved.lock().rules.iter().find(|r| r.pair == *pair).map(look)
    }

    fn adapters(&self, env: &Env) -> Result<&[Adapter], Thrown> {
        if let Some(known) = self.adapters.get() {
            return Ok(known);
        }
        let mut found = Vec::new();
        for service in bound::components(&self.session, ACTION) {
            let Some(meta) = service.meta_data.iter().find(|m| m.name == ACTION && m.is_resource()) else {
                continue;
            };
            let adapter = tag::read(env, meta.value.data as i32, "SyncAdapter", |tag| {
                let texts = (tag.text("contentAuthority")?, tag.text("accountType")?);
                let (Some(authority), Some(kind)) = texts else { return Ok(None) };
                Ok(Some(Adapter {
                    class: service.name.clone(),
                    authority,
                    kind,
                    visible: tag.flag("userVisible", true)?,
                    uploads: tag.flag("supportsUploading", true)?,
                    always: tag.flag("isAlwaysSyncable", false)?,
                    parallel: tag.flag("allowParallelSyncs", false)?,
                    settings: tag.text("settingsActivity")?,
                }))
            })?;
            found.extend(adapter);
        }
        Ok(self.adapters.get_or_init(|| found))
    }

    fn accounts(&self, env: &Env) -> Result<Vec<(String, String)>, Thrown> {
        let app = bound::application(env)?;
        let types = "(Landroid/content/Context;)Landroid/accounts/AccountManager;";
        let manager: Ref = env.call_static("android/accounts/AccountManager", "get", types, (app,))?;
        let all: Ref = env.call(manager, "getAccounts", "()[Landroid/accounts/Account;", ())?;
        let mut out = Vec::new();
        for account in env.elements::<Ref>(all)?.iter() {
            let pair = Pair::read(env, account, "")?;
            out.push((pair.name, pair.kind));
        }
        Ok(out)
    }

    fn tell(&self, env: &Env, what: i32) -> Result<(), Thrown> {
        let hearing: Vec<_> = self
            .observers
            .lock()
            .iter()
            .filter(|(mask, _)| mask & what != 0)
            .map(|(_, o)| o.clone())
            .collect();
        hearing.iter().try_for_each(|o| env.call(o.get(env), "onStatusChanged", "(I)V", (what,)))
    }

    /// Runs the adapters for an account, or for all without one, and for one authority, or for all without one.
    fn request(
        self: &Arc<Self>,
        env: &Env,
        account: Ref,
        authority: Option<&str>,
        extras: Ref,
    ) -> Result<(), Thrown> {
        let accounts = if account.is_null() {
            self.accounts(env)?
        } else {
            let one = Pair::read(env, account, "")?;
            vec![(one.name, one.kind)]
        };
        let extras = if extras.is_null() { new_bundle(env)? } else { extras };
        for adapter in self.adapters(env)?.iter().filter(|a| authority.is_none_or(|n| n == a.authority)) {
            for (name, kind) in accounts.iter().filter(|(_, kind)| *kind == adapter.kind) {
                let pair =
                    Pair { name: name.clone(), kind: kind.clone(), authority: adapter.authority.clone() };
                self.begin(env, adapter, pair, extras)?;
            }
        }
        Ok(())
    }

    fn begin(self: &Arc<Self>, env: &Env, adapter: &Adapter, pair: Pair, extras: Ref) -> Result<(), Thrown> {
        let (syncable, automatic) = self.look(&pair, |r| (r.syncable, r.automatic)).unwrap_or((-1, false));
        // `SYNC_EXTRAS_MANUAL` and `SYNC_EXTRAS_IGNORE_SETTINGS`.
        let is_wanted = flag(env, extras, "force")? || flag(env, extras, "ignore_settings")?;
        if syncable == 0 || !(is_wanted || automatic && self.saved.lock().master) {
            return Ok(());
        }
        if syncable < 0 && adapter.always {
            self.change(|s| s.rule(&pair).syncable = 1);
        }
        // The first run sets the adapter up. The wanted one comes after it.
        if syncable < 0 && !adapter.always {
            let next = Arc::new(env.global(extras));
            self.run(env, adapter, pair, with_flag(env, extras, INITIALIZE)?, Some(next))
        } else {
            self.run(env, adapter, pair, extras, None)
        }
    }

    /// Starts an adapter, or lets it run once more when it runs already.
    fn run(
        self: &Arc<Self>,
        env: &Env,
        adapter: &Adapter,
        pair: Pair,
        extras: Ref,
        next: Option<Arc<Global>>,
    ) -> Result<(), Thrown> {
        let context = self.context(env, pair.clone())?;
        {
            let mut runs = self.runs.lock();
            if let Some(run) = runs.iter_mut().find(|r| r.pair == pair) {
                run.next = Some(next.unwrap_or_else(|| Arc::new(env.global(extras))));
                return Ok(());
            }
            runs.push(Run {
                pair: pair.clone(),
                since: now(),
                extras: Arc::new(env.global(extras)),
                context: Arc::new(env.global(context)),
                adapter: None,
                bound: None,
                next,
            });
        }
        let intent = bound::intent_for(env, &self.session, ACTION, &adapter.class)?;
        let (own, wanted) = (self.clone(), pair.clone());
        let bound = Bound::new(env, intent, move |env, binder| own.connected(env, &wanted, binder))?;
        let late = {
            let mut runs = self.runs.lock();
            match runs.iter_mut().find(|r| r.pair == pair) {
                Some(run) => {
                    run.bound = Some(bound);
                    None
                }
                None => Some(bound),
            }
        };
        late.map_or(Ok(()), |bound| bound.end(env))?;
        self.tell(env, ACTIVE)
    }

    fn connected(&self, env: &Env, pair: &Pair, binder: Ref) -> Result<(), Thrown> {
        let types = "(Landroid/os/IBinder;)Landroid/content/ISyncAdapter;";
        let adapter: Ref =
            env.call_static("android/content/ISyncAdapter$Stub", "asInterface", types, (binder,))?;
        let found = {
            let mut runs = self.runs.lock();
            let Some(run) = runs.iter_mut().find(|r| r.pair == *pair && r.adapter.is_none()) else {
                return Ok(());
            };
            run.adapter = Some(Arc::new(env.global(adapter)));
            (run.context.clone(), run.extras.clone())
        };
        let types = "(Landroid/content/ISyncContext;Ljava/lang/String;Landroid/accounts/Account;\
                     Landroid/os/Bundle;)V";
        let authority = env.new_string(&pair.authority)?;
        let args = (found.0.get(env), authority, pair.account(env)?, found.1.get(env));
        binder::as_system(env, || env.call(adapter, "startSync", types, args))
    }

    /// `ISyncContext`, by which an adapter says that it is done.
    fn context(self: &Arc<Self>, env: &Env, pair: Pair) -> Result<Ref, Thrown> {
        let token = env.global(env.new_object("android/os/Binder", "()V", ())?);
        let own = self.clone();
        callback(env, "android/content/ISyncContext", move |env, call| {
            match &*call.method().name() {
                "onFinished" => own.finished(env, &pair, call.get(env, 0)?)?,
                // The adapter tells its runs apart by it.
                "asBinder" => return Ok(Value::Ref(token.get(env))),
                _ => {}
            }
            Ok(Value::Void)
        })
    }

    fn finished(self: &Arc<Self>, env: &Env, pair: &Pair, result: Ref) -> Result<(), Thrown> {
        let run = {
            let mut runs = self.runs.lock();
            let Some(at) = runs.iter().position(|r| r.pair == *pair) else { return Ok(()) };
            runs.remove(at)
        };
        run.bound.map_or(Ok(()), |bound| bound.end(env))?;
        let (failed, is_busy, may_help) = if result.is_null() {
            (false, false, false)
        } else {
            let is_busy: bool = env.field(result, "syncAlreadyInProgress")?;
            let soft: bool = env.call(result, "hasSoftError", "()Z", ())?;
            (env.call(result, "hasError", "()Z", ())?, is_busy, soft)
        };
        let next = match run.next {
            Some(next) => Some((0, next)),
            None if is_busy => Some((BUSY, run.extras)),
            None if may_help => Some((self.wait(pair, env.field::<i64>(result, "delayUntil")?), run.extras)),
            None => None,
        };
        if !failed {
            self.waits.lock().remove(pair);
            self.change(|s| s.rule(pair).done = now());
        }
        if let Some((wait, extras)) = next {
            let (own, pair) = (self.clone(), pair.clone());
            alarm::after(env, wait, move |env| {
                let account = pair.account(env)?;
                own.request(env, account, Some(&pair.authority), extras.get(env))
            });
        }
        self.tell(env, ACTIVE)?;
        self.tell(env, STATUS)
    }

    /// How long to wait after an error. `until` is a time in seconds that the adapter may give.
    fn wait(&self, pair: &Pair, until: i64) -> i64 {
        let mut waits = self.waits.lock();
        let wait = waits.entry(pair.clone()).or_insert(FIRST_RETRY / 2);
        *wait = (*wait * 2).min(LONGEST_RETRY);
        (*wait).max(until.saturating_mul(1000).saturating_sub(now()))
    }

    /// Something local has changed that the adapter sends.
    pub fn local_change(self: &Arc<Self>, env: &Env, authority: String) {
        if !self.collecting.lock().insert(authority.clone()) {
            return;
        }
        let own = self.clone();
        alarm::after(env, COLLECT, move |env| {
            own.collecting.lock().remove(&authority);
            let extras = with_flag(env, new_bundle(env)?, "upload")?;
            own.request(env, Ref::NULL, Some(&authority), extras)
        });
    }

    /// Sets the alarms for the periodic syncs of a pair.
    fn plan(self: &Arc<Self>, env: &Env, pair: &Pair) {
        let number = {
            let mut plan = self.plan.lock();
            let number = plan.entry(pair.clone()).or_default();
            *number += 1;
            *number
        };
        let next = self.look(pair, |r| {
            let due =
                |p: &Period| p.last.saturating_add(p.seconds.saturating_mul(1000)).saturating_sub(now());
            r.periods.iter().map(due).min()
        });
        let Some(wait) = next.flatten() else { return };
        let (own, pair) = (self.clone(), pair.clone());
        alarm::after(env, wait.max(1000), move |env| {
            if own.plan.lock().get(&pair) == Some(&number) { own.run_periods(env, &pair) } else { Ok(()) }
        });
    }

    fn run_periods(self: &Arc<Self>, env: &Env, pair: &Pair) -> Result<(), Thrown> {
        let is_there =
            self.accounts(env)?.iter().any(|(name, kind)| (name, kind) == (&pair.name, &pair.kind));
        if !is_there {
            // Its account was removed.
            self.change(|s| s.rules.retain(|r| r.pair != *pair));
            return Ok(());
        }
        let now = now();
        let due: Vec<Vec<u8>> = self.change(|s| {
            let periods = s.rule(pair).periods.iter_mut();
            let due = periods.filter(|p| p.last.saturating_add(p.seconds.saturating_mul(1000)) <= now);
            due.map(|p| {
                p.last = now;
                p.extras.clone()
            })
            .collect()
        });
        let account = pair.account(env)?;
        for extras in due {
            let extras = java::from_parcel(env, "android/os/Bundle", &extras)?;
            self.request(env, account, Some(&pair.authority), extras)?;
        }
        self.plan(env, pair);
        Ok(())
    }
}

type S = Arc<Syncs>;

pub(super) fn sync(s: &S, env: &Env, request: Ref) -> Result<(), Thrown> {
    let account: Ref = env.field(request, "mAccountToSync")?;
    let authority = java::text_field(env, request, "mAuthority")?;
    let extras: Ref = env.field(request, "mExtras")?;
    if env.field(request, "mIsPeriodic")? {
        let seconds = env.field(request, "mSyncRunTimeSecs")?;
        return add_period(s, env, account, authority.unwrap_or_default(), extras, seconds);
    }
    s.request(env, account, authority.as_deref(), extras)
}

pub(super) fn request(
    s: &S,
    env: &Env,
    account: Ref,
    authority: Option<String>,
    extras: Ref,
) -> Result<(), Thrown> {
    s.request(env, account, authority.as_deref(), extras)
}

pub(super) fn cancel(s: &S, env: &Env, account: Ref, authority: Option<String>) -> Result<(), Thrown> {
    let wanted = if account.is_null() { None } else { Some(Pair::read(env, account, "")?) };
    let fits = |r: &&Run| {
        authority.as_ref().is_none_or(|a| *a == r.pair.authority)
            && wanted.as_ref().is_none_or(|w| (&w.name, &w.kind) == (&r.pair.name, &r.pair.kind))
    };
    let mut found = Vec::new();
    for run in s.runs.lock().iter().filter(fits) {
        found.extend(run.adapter.clone().map(|a| (a, run.context.clone())));
    }
    // The adapter still says that it is done, and that ends the run.
    found.iter().try_for_each(|(adapter, context)| {
        env.call(adapter.get(env), "cancelSync", "(Landroid/content/ISyncContext;)V", (context.get(env),))
    })
}

pub(super) fn add_period(
    s: &S,
    env: &Env,
    account: Ref,
    authority: String,
    extras: Ref,
    seconds: i64,
) -> Result<(), Thrown> {
    let pair = Pair::read(env, account, &authority)?;
    let new = Period { seconds: seconds.max(SHORTEST), extras: java::to_parcel(env, extras)?, last: now() };
    s.change(|saved| {
        let periods = &mut saved.rule(&pair).periods;
        match periods.iter_mut().find(|p| p.extras == new.extras) {
            Some(known) => known.seconds = new.seconds,
            None => periods.push(new),
        }
    });
    s.plan(env, &pair);
    s.tell(env, SETTINGS)
}

pub(super) fn remove_period(
    s: &S,
    env: &Env,
    account: Ref,
    authority: String,
    extras: Ref,
) -> Result<(), Thrown> {
    let pair = Pair::read(env, account, &authority)?;
    let extras = java::to_parcel(env, extras)?;
    s.change(|saved| saved.rule(&pair).periods.retain(|p| p.extras != extras));
    s.plan(env, &pair);
    s.tell(env, SETTINGS)
}

pub(super) fn periods(s: &S, env: &Env, account: Ref, authority: String) -> Result<Ref, Thrown> {
    let pair = Pair::read(env, account, &authority)?;
    let all = s.look(&pair, |r| r.periods.clone()).unwrap_or_default();
    java::list(env, all, |period| {
        let types = "(Landroid/accounts/Account;Ljava/lang/String;Landroid/os/Bundle;J)V";
        let extras = java::from_parcel(env, "android/os/Bundle", &period.extras)?;
        let args = (pair.account(env)?, env.new_string(&pair.authority)?, extras, period.seconds);
        env.new_object("android/content/PeriodicSync", types, args)
    })
}

pub(super) fn syncable(s: &S, env: &Env, account: Ref, authority: String) -> Result<i32, Thrown> {
    let pair = Pair::read(env, account, &authority)?;
    Ok(s.look(&pair, |r| r.syncable).unwrap_or(-1))
}

pub(super) fn set_syncable(
    s: &S,
    env: &Env,
    account: Ref,
    authority: String,
    syncable: i32,
) -> Result<(), Thrown> {
    let pair = Pair::read(env, account, &authority)?;
    s.change(|saved| saved.rule(&pair).syncable = syncable.clamp(-1, 1));
    s.tell(env, SETTINGS)
}

pub(super) fn automatic(s: &S, env: &Env, account: Ref, authority: String) -> Result<bool, Thrown> {
    let pair = Pair::read(env, account, &authority)?;
    Ok(s.look(&pair, |r| r.automatic).unwrap_or(false))
}

pub(super) fn set_automatic(
    s: &S,
    env: &Env,
    account: Ref,
    authority: String,
    on: bool,
) -> Result<(), Thrown> {
    let pair = Pair::read(env, account, &authority)?;
    let before = s.change(|saved| std::mem::replace(&mut saved.rule(&pair).automatic, on));
    if before == on {
        return Ok(());
    }
    s.tell(env, SETTINGS)?;
    if on { s.request(env, account, Some(&authority), Ref::NULL) } else { Ok(()) }
}

pub(super) fn master(s: &S) -> bool {
    s.saved.lock().master
}

pub(super) fn set_master(s: &S, env: &Env, on: bool) -> Result<(), Thrown> {
    let before = s.change(|saved| std::mem::replace(&mut saved.master, on));
    if before == on {
        return Ok(());
    }
    s.tell(env, SETTINGS)?;
    if on { s.request(env, Ref::NULL, None, Ref::NULL) } else { Ok(()) }
}

pub(super) fn is_active(s: &S, env: &Env, account: Ref, authority: String) -> Result<bool, Thrown> {
    let pair = Pair::read(env, account, &authority)?;
    Ok(s.runs.lock().iter().any(|r| r.pair == pair))
}

/// If a run waits for the end of another one, or for its next try after an error.
pub(super) fn is_pending(s: &S, env: &Env, account: Ref, authority: String) -> Result<bool, Thrown> {
    let pair = Pair::read(env, account, &authority)?;
    Ok(s.waits.lock().contains_key(&pair) || s.runs.lock().iter().any(|r| r.pair == pair && r.next.is_some()))
}

pub(super) fn running(s: &S, env: &Env) -> Result<Ref, Thrown> {
    let all: Vec<(Pair, i64)> = s.runs.lock().iter().map(|r| (r.pair.clone(), r.since)).collect();
    java::list(env, all.into_iter().enumerate(), |(n, (pair, since))| {
        let types = "(ILandroid/accounts/Account;Ljava/lang/String;J)V";
        let args = (n as i32, pair.account(env)?, env.new_string(&pair.authority)?, since);
        env.new_object("android/content/SyncInfo", types, args)
    })
}

pub(super) fn status(s: &S, env: &Env, account: Ref, authority: String) -> Result<Ref, Thrown> {
    let pair = Pair::read(env, account, &authority)?;
    let Some(done) = s.look(&pair, |r| r.done).filter(|d| *d != 0) else { return Ok(Ref::NULL) };
    let out = env.new_object("android/content/SyncStatusInfo", "(I)V", (0,))?;
    env.set_field(out, "lastSuccessTime", done)?;
    Ok(out)
}

pub(super) fn types(s: &S, env: &Env) -> Result<Ref, Thrown> {
    java::array(env, "android/content/SyncAdapterType", s.adapters(env)?, |a| {
        let types = "(Ljava/lang/String;Ljava/lang/String;ZZZZLjava/lang/String;Ljava/lang/String;)V";
        let names = (env.new_string(&a.authority)?, env.new_string(&a.kind)?);
        let settings = java::text(env, a.settings.as_deref())?;
        let package = env.new_string(s.session.app.package())?;
        let args = (names.0, names.1, a.visible, a.uploads, a.always, a.parallel, settings, package);
        env.new_object("android/content/SyncAdapterType", types, args)
    })
}

pub(super) fn observe(s: &S, env: &Env, mask: i32, observer: Ref) {
    if !observer.is_null() {
        s.observers.lock().push((mask, Arc::new(env.global(observer))));
    }
}

pub(super) fn forget(s: &S, env: &Env, observer: Ref) {
    s.observers.lock().retain(|(_, o)| o.get(env) != observer);
}
