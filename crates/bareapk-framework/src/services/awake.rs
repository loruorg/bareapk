//! Wake locks, and what an app can ask about its use of power.

use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::activity::sleep;
use super::given::Given;
use super::{Context, needs};
use crate::phone::battery;
use crate::session::app_user;

/// A lock that an app holds, and who hears that the system has taken it.
struct Lock {
    token: Global,
    listener: Given,
}

/// The locks with a listener. Nothing puts the device to sleep but a person or a lock, so nobody asks for the others.
#[derive(Default)]
pub(super) struct Locks(Mutex<Vec<Lock>>);

impl Locks {
    /// `IPowerManager.acquireWakeLock`.
    #[allow(clippy::too_many_arguments)] // The method has them.
    pub fn acquire(
        &self,
        env: &Env,
        token: Ref,
        flags: i32,
        _tag: Ref,
        _package: Ref,
        _source: Ref,
        _history: Ref,
        _display: i32,
        listener: Ref,
    ) -> Result<(), Thrown> {
        // `PowerManager.ACQUIRE_CAUSES_WAKEUP`.
        if flags & 0x1000_0000 != 0 {
            sleep::wake(env, false)?;
        }
        self.listen(env, token, listener)
    }

    /// Tells a listener that the lock is held, unless it knows that.
    pub fn listen(&self, env: &Env, token: Ref, listener: Ref) -> Result<(), Thrown> {
        let new = Given::new(env, listener);
        {
            let mut all = self.0.lock();
            let old = all.iter().position(|lock| lock.token.get(env) == token);
            if old.is_some_and(|at| all[at].listener.is(env, &new)) {
                return Ok(());
            }
            old.map(|at| all.swap_remove(at));
            if listener.is_null() {
                return Ok(());
            }
            all.push(Lock { token: env.global(token), listener: new });
        }
        env.call(listener, "onStateChanged", "(Z)V", (true,))
    }

    pub fn release(&self, env: &Env, token: Ref) -> Result<(), Thrown> {
        let gone = {
            let mut all = self.0.lock();
            let at = all.iter().position(|lock| lock.token.get(env) == token);
            at.map(|at| all.swap_remove(at).listener)
        };
        gone.map_or(Ok(()), |listener| env.call(listener.get(env), "onStateChanged", "(Z)V", (false,)))
    }
}

/// `HealthStatsParceler` for a user of the device: the processor time of the app. The other values are not measured here, and
/// an app asks first which ones there are.
fn health(env: &Env, uid: i32) -> Result<Ref, Thrown> {
    const KEYS: &str = "android/os/health/UidHealthStats";
    if uid != app_user(env) as i32 {
        needs::check(env, &crate::session::session(env), &["BATTERY_STATS"])?;
    }
    let constants: Ref = env.static_field(KEYS, "CONSTANTS")?;
    let types = "(Landroid/os/health/HealthKeys$Constants;)V";
    let writer = env.new_object("android/os/health/HealthStatsWriter", types, (constants,))?;
    let used: i64 = env.call_static("android/os/Process", "getElapsedCpuTime", "()J", ())?;
    let key: i32 = env.static_field(KEYS, "MEASUREMENT_USER_CPU_TIME_MS")?;
    env.call::<()>(writer, "addMeasurement", "(IJ)V", (key, used))?;
    let types = "(Landroid/os/health/HealthStatsWriter;)V";
    env.new_object("android/os/health/HealthStatsParceler", types, (writer,))
}

pub(super) fn battery_stats(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let session = context.session.clone();
    context
        .service(())
        .method("isCharging", move |_: &(), _: &Env| battery::is_charging(&session.device))
        .method("takeUidSnapshot", |_: &(), env: &Env, uid: i32| health(env, uid))
        .method("takeUidSnapshots", |_: &(), env: &Env, uids: Ref| {
            let uids = env.read_array::<i32>(uids)?;
            crate::java::array(env, "android/os/health/HealthStatsParceler", uids, |uid| health(env, uid))
        })
        .build(env)
}
