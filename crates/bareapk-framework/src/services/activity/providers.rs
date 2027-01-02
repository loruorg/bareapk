//! Providers of the app that run in another process than the one that asks. Each process makes its own providers at its start and
//! publishes them. The first one knows them all, and lets others wait for a provider whose process is still beginning.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bareapk_apk::manifest::Component;
use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::{Condvar, Mutex};

use super::stack;
use crate::java;
use crate::processes::{self, Errand};
use crate::services::given::Given;
use crate::services::package::info;
use crate::services::provider;
use crate::session::{Session, session};

struct Published {
    authorities: Vec<String>,
    process: String,
    /// `IContentProvider`.
    provider: Arc<Global>,
}

/// Who waits for a provider.
enum Who {
    /// The `IApplicationThread` of a process of an app, which hears of it in a message.
    Process(Given),
    /// A tool without such a thread. Its call does not come back before.
    Tool(Arc<Desk>),
}

/// Where the thread of a call waits for its provider. The answer has none when nobody can make it.
#[derive(Default)]
struct Desk {
    answer: Mutex<Option<Option<Arc<Global>>>>,
    is_there: Condvar,
}

/// Somebody waits for a provider.
struct Waiting {
    authority: String,
    /// The process that will have it.
    process: String,
    who: Who,
    /// `ProviderInfo`.
    info: Arc<Global>,
}

#[derive(Default)]
struct State {
    ready: Vec<Published>,
    waiting: Vec<Waiting>,
}

#[derive(Default)]
struct Providers(Mutex<State>);

#[derive(Default)]
struct Slot(OnceLock<Arc<Providers>>);

fn all(env: &Env) -> Arc<Providers> {
    env.vm().extension::<Slot>().0.get_or_init(Arc::default).clone()
}

/// A `ContentProviderHolder` for a process that does not make the provider itself. Without the provider that one has to wait.
fn holder(env: &Env, info: Ref, provider: Ref) -> Result<Ref, Thrown> {
    let types = "(Landroid/content/pm/ProviderInfo;)V";
    let holder = env.new_object("android/app/ContentProviderHolder", types, (info,))?;
    env.set_field(holder, "provider", provider)?;
    env.set_field(holder, "noReleaseNeeded", true)?;
    java::set_known(env, holder, "mLocal", false)?;
    Ok(holder)
}

fn tell(env: &Env, waiting: &Waiting, provider: Ref) -> Result<(), Thrown> {
    let thread = match &waiting.who {
        Who::Process(thread) => thread,
        Who::Tool(desk) => {
            let provider = provider.non_null().map(|provider| Arc::new(env.global(provider)));
            *desk.answer.lock() = Some(provider);
            desk.is_there.notify_all();
            return Ok(());
        }
    };
    let holder = holder(env, waiting.info.get(env), provider)?;
    let arguments = (holder, env.new_string(&waiting.authority)?, 0, !provider.is_null());
    let types = "(Landroid/app/ContentProviderHolder;Ljava/lang/String;IZ)V";
    thread.tell(env, |thread| env.call(thread, "notifyContentProviderPublishStatus", types, arguments))
}

/// `ProviderInfo` of the provider of a package. None when no package has the authority.
fn info_of(env: &Env, session: &Session, authority: &str) -> Result<Option<Ref>, Thrown> {
    let found = session.packages().into_iter().find_map(|app| {
        let has = |p: &&Component| p.enabled && p.authorities.iter().any(|own| own == authority);
        let component = app.manifest.providers.iter().find(has).cloned()?;
        Some((app, component))
    });
    found.map(|(app, component)| info::component(env, &app, &component, 0)).transpose()
}

/// The `ContentProviderHolder` for a tool, which has no application. Its process is started for that, and the call waits for it.
pub(super) fn for_tool(env: &Env, session: &Arc<Session>, authority: &str) -> Result<Ref, Thrown> {
    /// How long a phone waits.
    const PATIENCE: Duration = Duration::from_secs(20);
    let Some(info) = info_of(env, session, authority)?.filter(|_| processes::can_split(session)) else {
        return provider::holder(env, session, authority);
    };
    let desk = Arc::new(Desk::default());
    let found = all(env).give(env, session, Who::Tool(desk.clone()), authority, info)?;
    if found.is_null() || !env.field::<Ref>(found, "provider")?.is_null() {
        return Ok(found);
    }
    let answer = env.blocking(|| {
        let mut answer = desk.answer.lock();
        desk.is_there.wait_while_for(&mut answer, |answer| answer.is_none(), PATIENCE);
        answer.take().flatten()
    });
    match answer {
        Some(provider) => holder(env, info, provider.get(env)),
        None => {
            session.log_error("ActivityManager", &format!("no process has made the provider {authority}"));
            Ok(Ref::NULL)
        }
    }
}

/// The `ContentProviderHolder` of a provider of another process than that with this `IApplicationThread`. None when the caller has to
/// make the provider itself, and for one that the app does not have.
pub(super) fn elsewhere(
    env: &Env,
    session: &Session,
    thread: Ref,
    authority: &str,
) -> Result<Option<Ref>, Thrown> {
    if !processes::can_have_others(session) {
        return Ok(None);
    }
    let Some(info) = info_of(env, session, authority)? else { return Ok(None) };
    let is_own = thread.is_null() || thread == stack(env).thread(env);
    if is_own {
        if env.field(info, "multiprocess")? || processes::elsewhere(env, session, info)?.is_none() {
            return Ok(None);
        }
        if session.other().is_some() {
            return ask_first(env, authority).map(Some);
        }
    }
    all(env).give(env, session, Who::Process(Given::new(env, thread)), authority, info).map(Some)
}

/// The `ContentProviderHolder` that the first process has for an authority.
pub(crate) fn ask_first(env: &Env, authority: &str) -> Result<Ref, Thrown> {
    let manager = crate::services::first_activity_manager(env)?;
    let (thread, package) = (stack(env).thread(env), env.new_string(session(env).app.package())?);
    let types = "(Landroid/app/IApplicationThread;Ljava/lang/String;Ljava/lang/String;IZ)Landroid/app/ContentProviderHolder;";
    env.call(manager, "getContentProvider", types, (thread, package, env.new_string(authority)?, 0, true))
}

impl Providers {
    fn give(
        &self,
        env: &Env,
        session: &Session,
        who: Who,
        authority: &str,
        info: Ref,
    ) -> Result<Ref, Thrown> {
        let text = |name: &str| java::text_field(env, info, name).map(Option::unwrap_or_default);
        let (process, package) = (text("processName")?, text("packageName")?);
        let new = Waiting {
            authority: authority.to_owned(),
            process: process.clone(),
            who,
            info: Arc::new(env.global(info)),
        };
        let ready = {
            let mut state = self.0.lock();
            let has = |p: &&Published| p.authorities.iter().any(|own| own == authority);
            let ready = state.ready.iter().find(has).map(|p| p.provider.clone());
            if ready.is_none() {
                state.waiting.push(new);
            }
            ready
        };
        if let Some(ready) = ready {
            return holder(env, info, ready.get(env));
        }
        // The first process has made its providers, or does it now, unless it only serves others.
        let is_there = session.processes.is_first(&process) && !session.processes.only_serves();
        if !is_there && let Err(why) = session.processes.ask(&process, Errand::Open { package }) {
            let text = format!("the process {process} for the provider {authority} cannot start: {why}");
            session.log_error("ActivityManager", &text);
            self.give_up(env, &process)?;
            return Ok(Ref::NULL);
        }
        holder(env, info, Ref::NULL)
    }

    /// Nobody in a process publishes anything any more.
    fn give_up(&self, env: &Env, process: &str) -> Result<(), Thrown> {
        let gone: Vec<Waiting> = {
            let mut state = self.0.lock();
            state.ready.retain(|p| p.process != process);
            state.waiting.extract_if(.., |w| w.process == process).collect()
        };
        gone.iter().try_for_each(|waiting| tell(env, waiting, Ref::NULL))
    }
}

/// A process has made its providers. `holders` is a list of `ContentProviderHolder`s. Only the first process gets this.
pub(super) fn publish(env: &Env, holders: Ref) -> Result<(), Thrown> {
    // Another process can come later and ask for them.
    if holders.is_null() || !processes::can_split(&session(env)) {
        return Ok(());
    }
    java::for_each(env, holders, |holder| {
        let info: Ref = env.field(holder, "info")?;
        let text = |name: &str| java::text_field(env, info, name).map(Option::unwrap_or_default);
        let authorities: Vec<String> = text("authority")?.split(';').map(str::to_owned).collect();
        let provider = Arc::new(env.global(env.field(holder, "provider")?));
        let process = text("processName")?;
        let served: Vec<Waiting> = {
            let all = all(env);
            let mut state = all.0.lock();
            let served = state.waiting.extract_if(.., |w| authorities.contains(&w.authority)).collect();
            state.ready.retain(|p| p.authorities != authorities);
            state.ready.push(Published { authorities, process, provider: provider.clone() });
            served
        };
        served.iter().try_for_each(|waiting| tell(env, waiting, provider.get(env)))
    })
}

/// A process has ended or could not start.
pub(crate) fn ended(env: &Env, process: &str) -> Result<(), Thrown> {
    match env.vm().extension::<Slot>().0.get() {
        Some(all) => all.give_up(env, process),
        None => Ok(()),
    }
}

/// The MIME type of an address, or null. It makes the provider when none runs.
pub(super) fn type_of(env: &Env, uri: Ref) -> Result<Ref, Thrown> {
    let app = crate::services::bound::application(env)?;
    if app.is_null() {
        return Ok(Ref::NULL);
    }
    let resolver: Ref = env.call(app, "getContentResolver", "()Landroid/content/ContentResolver;", ())?;
    let types = "(Landroid/net/Uri;)Landroid/content/ContentProviderClient;";
    let client: Ref = env.call(resolver, "acquireUnstableContentProviderClient", types, (uri,))?;
    if client.is_null() {
        return Ok(Ref::NULL);
    }
    let kind = env.call(client, "getType", "(Landroid/net/Uri;)Ljava/lang/String;", (uri,))?;
    env.call::<()>(client, "close", "()V", ())?;
    Ok(kind)
}
