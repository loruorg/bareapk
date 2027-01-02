//! Jobs that wait for a change of content, for example for a new photo.

use std::sync::Arc;

use bareapk_vm::{Env, Global, Kind, Ref, This, Thrown};
use parking_lot::Mutex;

use super::{Jobs, State, jobs, long};
use crate::java;
use crate::services::{alarm, needs};

/// How long a job waits after the last change, and after the first one, when the app does not say it. The least of both.
const PAUSE: (i64, i64) = (10_000, 500);
const MOST: (i64, i64) = (2 * 60 * 1000, 1000);
/// Addresses that a job hears of. With more it gets none, as on a phone, and looks itself.
const MOST_URIS: usize = 50;

#[derive(Default)]
struct Heard {
    uris: Vec<Arc<Global>>,
    /// How often something has changed.
    changes: u64,
    /// The job may run now.
    is_ready: bool,
}

pub(super) struct Watch {
    /// `IContentObserver`.
    observer: Arc<Global>,
    heard: Mutex<Heard>,
}

fn delay(env: &Env, info: Ref, name: &str, (usual, least): (i64, i64)) -> Result<i64, Thrown> {
    let wanted = long(env, info, name)?;
    Ok(if wanted < 0 { usual } else { wanted.max(least) })
}

impl Watch {
    /// Begins to watch what the description of a job names. None for a job that does not wait for a change.
    pub fn new(env: &Env, number: u64, info: Ref) -> Result<Option<Arc<Watch>>, Thrown> {
        const KIND: &str = "android/app/job/JobInfo$TriggerContentUri";
        const INTERFACE: &str = "android/database/IContentObserver";
        const CLASS: &str = "com/android/internal/service/job_observer";
        /// `TriggerContentUri.FLAG_NOTIFY_FOR_DESCENDANTS`
        const DESCENDANTS: i32 = 1;
        let triggers: Ref = env.call(info, "getTriggerContentUris", &format!("()[L{KIND};"), ())?;
        if triggers.is_null() {
            return Ok(None);
        }
        Kind::ensure(env, CLASS, || {
            Kind::new(CLASS, "android/os/Binder", &[INTERFACE]).method(
                "onChangeEtc",
                |number: &This<u64>, env: &Env, _own: bool, uris: Ref| {
                    jobs(env).content_changed(env, **number, uris)
                },
            )
        })?;
        let observer = env.new_of_kind(CLASS, "()V", (), number)?;
        let content = crate::services::find(env, "content")?;
        for trigger in env.elements::<Ref>(triggers)?.iter() {
            let uri: Ref = env.call(trigger, "getUri", "()Landroid/net/Uri;", ())?;
            let descendants = env.call::<i32>(trigger, "getFlags", "()I", ())? & DESCENDANTS != 0;
            let user: i32 = env.call_static("android/os/UserHandle", "myUserId", "()I", ())?;
            let text = format!("(Landroid/net/Uri;ZL{INTERFACE};II)V");
            let arguments = (uri, descendants, observer, user, 0);
            needs::as_system(|| env.call::<()>(content, "registerContentObserver", &text, arguments))?;
        }
        Ok(Some(Arc::new(Watch { observer: Arc::new(env.global(observer)), heard: Mutex::default() })))
    }

    pub fn is_ready(&self) -> bool {
        self.heard.lock().is_ready
    }

    pub fn end(&self, env: &Env) -> Result<(), Thrown> {
        let content = crate::services::find(env, "content")?;
        let text = "(Landroid/database/IContentObserver;)V";
        env.call(content, "unregisterContentObserver", text, (self.observer.get(env),))
    }

    /// The changed addresses and their authorities, for `JobParameters`.
    pub fn changes(&self, env: &Env) -> Result<(Ref, Ref), Thrown> {
        let uris = self.heard.lock().uris.clone();
        let mut names: Vec<String> = Vec::new();
        for uri in &uris {
            let name = env.call(uri.get(env), "getAuthority", "()Ljava/lang/String;", ())?;
            names.extend(java::string(env, name)?.filter(|name| !names.contains(name)));
        }
        let names = java::array(env, "java/lang/String", names, |name| env.new_string(&name))?;
        if uris.len() >= MOST_URIS {
            return Ok((Ref::NULL, names));
        }
        Ok((java::array(env, "android/net/Uri", uris, |uri| Ok(uri.get(env)))?, names))
    }
}

impl Jobs {
    /// Something that a job watches has changed. More changes often follow, so it waits for a pause.
    fn content_changed(&self, env: &Env, number: u64, uris: Ref) -> Result<(), Thrown> {
        let job = self.find(number).filter(|job| matches!(job.state, State::Waiting));
        let Some((info, watch)) = job.and_then(|job| Some((job.info, job.watch?))) else { return Ok(()) };
        let uris: Vec<_> = env.elements::<Ref>(uris)?.iter().map(|uri| Arc::new(env.global(uri))).collect();
        let (is_first, changes) = {
            let mut heard = watch.heard.lock();
            let room = MOST_URIS.saturating_sub(heard.uris.len());
            heard.uris.extend(uris.into_iter().take(room));
            heard.changes += 1;
            (heard.changes == 1, heard.changes)
        };
        let (pause, most) = (
            delay(env, info.get(env), "getTriggerContentUpdateDelay", PAUSE)?,
            delay(env, info.get(env), "getTriggerContentMaxDelay", MOST)?,
        );
        let wait = |millis: i64, after: Option<u64>| {
            let watch = Arc::downgrade(&watch);
            alarm::after(env, millis, move |env| {
                let Some(watch) = watch.upgrade() else { return Ok(()) };
                {
                    let mut heard = watch.heard.lock();
                    if heard.is_ready || after.is_some_and(|changes| changes != heard.changes) {
                        return Ok(());
                    }
                    heard.is_ready = true;
                }
                jobs(env).start(env, number)
            });
        };
        wait(pause, Some(changes));
        if is_first {
            wait(most, None);
        }
        Ok(())
    }
}
