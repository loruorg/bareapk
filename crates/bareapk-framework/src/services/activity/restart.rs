//! What comes after the end of a process beside the first one. Its services start again when they are still wanted: because somebody
//! has bound them, or because they have asked for it with what `onStartCommand` gave.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bareapk_os::binder::Packed;
use bareapk_vm::{Env, Ref, Thrown, Vm};
use parking_lot::Mutex;

use super::loading::is_stopped;
use super::services::{self, Remains, services};
use super::{far, stack};
use crate::java;
use crate::natives::os::remote;
use crate::processes::{self, Errand};
use crate::services::{alarm, notification};
use crate::session::{Session, session};

/// `Service.START_*`, what `onStartCommand` gives.
const NOT_STICKY: i32 = 2;
const REDELIVER: i32 = 3;
/// `Service.START_FLAG_*`.
const FLAG_REDELIVERY: i32 = 1;
const FLAG_RETRY: i32 = 2;
/// An intent comes at most so many times when the process dies with it, or after it was done.
const MOST_TRIES: i32 = 3;
const MOST_DONE: i32 = 6;

/// The wait before a service starts again, and how much longer each further wait is.
const FIRST_WAIT: i64 = 1000;
const LONGER: i64 = 4;
/// A service that has run so long has a clean record.
const CLEAN: Duration = Duration::from_secs(60);
/// A service that has died so often does not come back.
const MOST_DEATHS: u32 = 16;

/// An intent for `onStartCommand`, for the case that the process dies.
#[derive(Clone)]
pub(super) struct Start {
    number: i32,
    /// The intent as the bytes of a `Parcel`.
    bytes: Arc<Vec<u8>>,
    tries: i32,
    done: i32,
}

/// What a started service wants after the death of its process.
#[derive(Default)]
pub(super) struct Wish {
    /// Intents that were not done, or that the service wants again.
    starts: Vec<Start>,
    /// It wants to run without an intent, too.
    is_sticky: bool,
}

impl Wish {
    /// The service gets an intent.
    pub fn begin(&mut self, start: Option<Start>) {
        self.starts.extend(start);
        self.is_sticky = true;
    }

    /// `onStartCommand` has answered for a start.
    pub fn done(&mut self, number: i32, is_last: bool, answer: i32) {
        if answer == REDELIVER {
            self.starts
                .iter_mut()
                .filter(|s| s.number == number)
                .for_each(|s| (s.tries, s.done) = (0, s.done + 1));
        } else {
            self.starts.retain(|s| s.number != number);
        }
        if is_last {
            self.is_sticky = !matches!(answer, NOT_STICKY | REDELIVER);
        }
    }

    /// The service has done all starts up to this one.
    pub fn stop(&mut self, number: i32) {
        self.starts.retain(|s| number >= 0 && s.number > number);
    }

    /// The starts after the death of the process. One without an intent is for a service that only wants to run.
    pub(super) fn after_death(&self) -> Vec<Option<Start>> {
        let again = self.starts.iter().filter(|s| s.tries < MOST_TRIES && s.done < MOST_DONE);
        let again: Vec<_> = again.cloned().map(Some).collect();
        if again.is_empty() && self.is_sticky { vec![None] } else { again }
    }
}

/// The start that a process notes for the case of its death. The only one takes the app with it, so it notes none.
pub(super) fn note(
    env: &Env,
    intent: Ref,
    number: i32,
    tries: i32,
    done: i32,
) -> Result<Option<Start>, Thrown> {
    if !processes::can_have_others(&session(env)) || intent.is_null() {
        return Ok(None);
    }
    let bytes = Arc::new(stack::to_bytes(env, intent)?);
    Ok(Some(Start { number, bytes, tries: tries + 1, done }))
}

/// What a process leaves when it ends.
pub(crate) struct Left {
    services: Vec<Service>,
    /// Intents of services that it was told to start and did not come to.
    missed: Mutex<Vec<Packed>>,
}

/// A service that ran in a process that has ended.
#[derive(Clone)]
struct Service {
    package: String,
    class: String,
    starts: Vec<Option<Start>>,
    /// ID of its notification.
    notification: Option<i32>,
    /// Milliseconds until it may start again. None when it has died too often.
    wait: Option<i64>,
}

/// How often and when services have died.
#[derive(Default)]
struct Record(Mutex<HashMap<String, (u32, i64, Instant)>>);

impl Record {
    fn wait(&self, class: &str, now: Instant) -> Option<i64> {
        let mut all = self.0.lock();
        let known = all.get(class).filter(|(_, _, last)| now.duration_since(*last) < CLEAN);
        let (deaths, wait) = known.map_or((1, FIRST_WAIT), |(deaths, wait, _)| (deaths + 1, wait * LONGER));
        all.insert(class.to_owned(), (deaths, wait, now));
        (deaths < MOST_DEATHS).then_some(wait)
    }
}

/// What a process leaves, before its runtime is gone.
pub(crate) fn left(session: &Session, vm: &Vm, missed: Vec<Packed>) -> Left {
    let record = session.state::<Record>();
    let now = Instant::now();
    let left = |Remains { package, class, starts, notification }| {
        let wait = record.wait(&class, now);
        Service { package, class, starts, notification, wait }
    };
    let services = services::remains(vm).into_iter().map(left).collect();
    Left { services, missed: Mutex::new(missed) }
}

impl Left {
    /// The services that start again, with what they have missed.
    fn to_start(&self, env: &Env) -> Result<Vec<Service>, Thrown> {
        let mut all = self.services.clone();
        let missed = std::mem::take(&mut *self.missed.lock());
        for packed in missed {
            let intent =
                remote::unpack(env, packed, |parcel| java::read_from(env, parcel, "android/content/Intent"))?;
            let info = services(env).resolve(env, intent, None)?;
            if info.is_null() {
                continue;
            }
            let text = |name: &str| java::text_field(env, info, name).map(Option::unwrap_or_default);
            let (package, class) = (text("packageName")?, text("name")?);
            let start =
                Start { number: 0, bytes: Arc::new(stack::to_bytes(env, intent)?), tries: 1, done: 0 };
            let at = all.iter().position(|service| service.class == class).unwrap_or_else(|| {
                let wait = session(env).state::<Record>().wait(&class, Instant::now());
                all.push(Service { package, class, starts: Vec::new(), notification: None, wait });
                all.len() - 1
            });
            // One that only wanted to run has something to do now.
            all[at].starts.retain(Option::is_some);
            all[at].starts.push(Some(start));
        }
        let own = session(env);
        all.retain(|service| !service.starts.is_empty() && !is_stopped(&own, &service.package));
        Ok(all)
    }
}

/// A process has ended. All others hear it. The first one starts what the services have asked for, and each one binds again what it
/// had bound there.
pub(crate) fn ended(env: &Env, process: &str, number: u64, left: &Left) -> Result<(), Thrown> {
    if session(env).other().is_none() {
        if number == processes::FIRST {
            services(env).forget_all(env)?;
        }
        for id in left.services.iter().filter_map(|service| service.notification) {
            notification::let_go(env, id, true)?;
        }
        for service in left.to_start(env)? {
            let (Some(wait), process) = (service.wait, process.to_owned()) else { continue };
            alarm::after(env, wait, move |env| start_again(env, &process, &service));
        }
    }
    let of = |class: &str| left.services.iter().find(|service| service.class == class);
    let wait = |class: &str| of(class).map_or(Some(FIRST_WAIT), |service| service.wait);
    far::ended(env, process, wait)
}

fn start_again(env: &Env, process: &str, service: &Service) -> Result<(), Thrown> {
    for start in &service.starts {
        let packed = remote::pack(env, |parcel| {
            let text = |text: &str| -> Result<(), Thrown> {
                env.call(parcel, "writeString", "(Ljava/lang/String;)V", (env.new_string(text)?,))
            };
            text(&service.package)?;
            text(&service.class)?;
            let int = |value: i32| env.call::<()>(parcel, "writeInt", "(I)V", (value,));
            int(start.as_ref().map_or(0, |s| s.tries))?;
            int(start.as_ref().map_or(0, |s| s.done))?;
            let bytes = start.as_ref().map(|s| env.new_array_from::<i8>(bytemuck::cast_slice(&s.bytes)));
            let bytes = bytes.transpose()?.unwrap_or(Ref::NULL);
            env.call(parcel, "writeByteArray", "([B)V", (bytes,))
        })?;
        services(env).send(env, process, Errand::Again(packed));
    }
    Ok(())
}

/// Starts a service again in this new process.
pub(crate) fn take_again(env: &Env, parcel: Ref) -> Result<(), Thrown> {
    let text = || java::string(env, env.call(parcel, "readString", "()Ljava/lang/String;", ())?);
    let (Some(package), Some(class)) = (text()?, text()?) else { return Ok(()) };
    let int = || env.call::<i32>(parcel, "readInt", "()I", ());
    let (tries, done) = (int()?, int()?);
    let bytes: Ref = env.call(parcel, "createByteArray", "()[B", ())?;
    let intent = if bytes.is_null() {
        Ref::NULL
    } else {
        let bytes: Vec<u8> = env.read_array::<i8>(bytes)?.into_iter().map(|b| b as u8).collect();
        java::from_parcel(env, "android/content/Intent", &bytes)?
    };
    let names = (env.new_string(&package)?, env.new_string(&class)?);
    let service = env.new_object("android/content/Intent", "()V", ())?;
    let types = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
    env.call::<Ref>(service, "setClassName", types, names)?;
    let flags = if done > 0 { FLAG_REDELIVERY } else { 0 } | if tries > 0 { FLAG_RETRY } else { 0 };
    services(env).start_again(env, service, intent, (flags, tries, done))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(number: i32, tries: i32) -> Start {
        Start { number, bytes: Arc::default(), tries, done: 0 }
    }

    fn numbers(wish: &Wish) -> Vec<Option<i32>> {
        wish.after_death().iter().map(|s| s.as_ref().map(|s| s.number)).collect()
    }

    #[test]
    fn a_service_says_what_it_wants_after_a_death() {
        let mut wish = Wish::default();
        assert_eq!(numbers(&wish), []);
        // In the middle of the work the intent comes again, but not for ever.
        wish.begin(Some(start(1, 1)));
        assert_eq!(numbers(&wish), [Some(1)]);
        wish.starts[0].tries = MOST_TRIES;
        assert_eq!(numbers(&wish), [None]);
        // `START_STICKY`, `START_NOT_STICKY` and `START_REDELIVER_INTENT`.
        wish.done(1, true, 1);
        assert_eq!(numbers(&wish), [None]);
        wish.begin(Some(start(2, 1)));
        wish.done(2, true, NOT_STICKY);
        assert_eq!(numbers(&wish), []);
        wish.begin(Some(start(3, 1)));
        wish.begin(Some(start(4, 1)));
        wish.done(3, false, REDELIVER);
        wish.done(4, true, REDELIVER);
        assert_eq!(numbers(&wish), [Some(3), Some(4)]);
        assert_eq!(wish.starts.iter().map(|s| (s.tries, s.done)).collect::<Vec<_>>(), [(0, 1), (0, 1)]);
        wish.stop(3);
        assert_eq!(numbers(&wish), [Some(4)]);
        wish.stop(-1);
        assert_eq!(numbers(&wish), []);
    }

    #[test]
    fn each_death_makes_the_wait_longer_until_the_record_is_clean() {
        let (record, begin) = (Record::default(), Instant::now());
        let at = |seconds: u64| record.wait("a.B", begin + Duration::from_secs(seconds));
        assert_eq!([at(0), at(2), at(7)], [Some(1000), Some(4000), Some(16000)]);
        assert_eq!(record.wait("a.C", begin), Some(1000));
        assert_eq!(at(90), Some(1000));
        let all: Vec<_> = (0..MOST_DEATHS).map(|_| at(91)).collect();
        assert_eq!(all.last(), Some(&None));
    }
}
