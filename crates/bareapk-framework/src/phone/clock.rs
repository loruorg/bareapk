//! The clock: the time on the wall, which can change while an app is open, and the time since somebody has switched the phone on.
//! The kernel adds both to the clocks of the computer, so everybody who asks gets the same.

use std::path::Path;
use std::sync::Arc;

use bareapk_control::phone::Change;
use bareapk_control::{Failure, FailureKind, Phone};
use bareapk_os::{NANOS, Os, PhoneClock, PhoneStart, Time};
use bareapk_vm::{Env, Thrown, Vm};

use super::Part;
use crate::screen;
use crate::services::activity::broadcasts::broadcasts;
use crate::services::provider::wait_for_reminders;
use crate::services::{alarm, clock, ui_mode};
use crate::session::{Session, session};

pub(super) const CLOCK: Part =
    Part { works: &["clock"], fill, only_shown, heard, announce, ..Part::new("clock") };

const MILLI: i64 = NANOS / 1000;
/// The year 2200. Programs count nanoseconds in 64 bits, which end some time after it.
const LAST: i64 = 7_258_118_400_000;

/// When somebody has switched the phone on. The first process of a session settles that, and each later one has it from there: the
/// clock can show another time by then.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Start {
    /// What the clock of the phone showed then, in milliseconds since 1970. None is the start of the computer.
    pub shown: Option<i64>,
    /// The same for the kernel, in a later process.
    settled: Option<PhoneStart>,
}

impl Start {
    pub fn of(phone: &Phone, profile: &Path) -> Start {
        Start { shown: started_at(phone, profile), settled: None }
    }

    /// For the process that comes after the one with this kernel.
    pub fn settled(self, os: &Os) -> Start {
        Start { settled: Some(os.start()), ..self }
    }
}

/// For the kernel, before the first program.
pub(crate) fn of_kernel_clock(phone: &Phone, start: Start) -> PhoneClock {
    let offset_ms = phone.clock.offset_ms.unwrap_or_default();
    PhoneClock { offset_ms, started_at_ms: start.shown, settled: start.settled }
}

/// The start that the phone gives. One that does not say it was started again within the last days, at a time that it keeps from
/// one session to the next. Without a phone, the time of the computer counts.
fn started_at(phone: &Phone, profile: &Path) -> Option<i64> {
    const HOUR: i64 = 3_600_000;
    /// A person starts a phone again about so often.
    const TURN: i64 = 9 * 24 * HOUR;
    if *phone == Phone::default() {
        return None;
    }
    let given = phone.clock.started_at.and_then(|at| i64::try_from(at).ok());
    given.or_else(|| {
        let who = &phone.identity;
        let names = [&who.android_id, &who.serial, &who.device, &who.name].into_iter().flatten();
        let mut name: String = names.map(String::as_str).collect();
        if name.is_empty() {
            // The usual `android_id` comes from this too.
            name = profile.display().to_string();
        }
        let sum = name.bytes().fold(0xcbf2_9ce4_8422_2325u64, |sum, byte| {
            (sum ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
        });
        let moment = (sum >> 16) as i64 % TURN;
        // By the clock of the computer, so that the phone runs on when somebody sets its own. It runs for an hour at least.
        let latest = Time::now().as_nanos() / MILLI - HOUR;
        let at = latest - (latest - moment).rem_euclid(TURN);
        Some(at.saturating_add(phone.clock.offset_ms.unwrap_or_default()).max(0))
    })
}

/// What the clock on the wall of the phone shows, before there is a kernel for it.
fn now(phone: &Phone) -> i64 {
    (Time::now().as_nanos() / MILLI).saturating_add(phone.clock.offset_ms.unwrap_or_default())
}

pub(super) fn check(phone: &Phone) -> Result<(), Failure> {
    match phone.clock.offset_ms {
        Some(offset) if !(0..LAST).contains(&now(phone)) => Err(Failure::new(
            FailureKind::InvalidRequest,
            format!(
                "device.clock.offset_ms is {offset}. It must leave the clock of the phone between 1970 and 2200."
            ),
        )),
        _ => Ok(()),
    }
}

/// Nobody can switch a phone on tomorrow. Later its clock can go back behind that time, as on a phone.
pub(super) fn check_start(phone: &Phone) -> Result<(), Failure> {
    let now = now(phone);
    match phone.clock.started_at {
        Some(at) if i64::try_from(at).map_or(true, |at| at > now) => Err(Failure::new(
            FailureKind::InvalidRequest,
            format!(
                "device.clock.started_at is {at}. It must not be later than the clock of the phone, which shows {now}."
            ),
        )),
        _ => Ok(()),
    }
}

fn fill(vm: &Arc<Vm>, _: &Session, phone: &mut Phone) {
    let os = vm.os();
    phone.clock.offset_ms.get_or_insert(os.clock_offset());
    phone.clock.started_at.get_or_insert((os.started_at() / MILLI).max(0) as u64);
}

/// A program that began to read the clock of the computer by itself goes on with that.
fn only_shown(vm: &Arc<Vm>, _: &Phone) -> Vec<String> {
    let os = vm.os();
    if os.clock_offset() != 0 && os.has_clock_readers() { vec!["clock.offset_ms".into()] } else { Vec::new() }
}

fn heard(env: &Env, change: &Change) -> Result<(), Thrown> {
    env.vm().os().set_clock_offset(change.phone.clock.offset_ms.unwrap_or_default());
    Ok(())
}

fn announce(env: &Env, change: &Change) -> Result<(), Thrown> {
    if !change.has("clock.offset_ms") {
        return Ok(());
    }
    // Who waits for a time of day waits for another time now.
    alarm::look_again(env);
    let offset = |phone: &Phone| phone.clock.offset_ms.unwrap_or_default();
    clock::time_changed(env, offset(&change.phone) - offset(&change.before))?;
    ui_mode::time_changed(env)?;
    wait_for_reminders(env, &session(env))?;
    screen::of(env.vm()).bars.time_changed(env);
    broadcasts(env).send_system(env, "android.intent.action.TIME_SET", |_| Ok(()))
}

#[cfg(test)]
mod tests {
    use bareapk_control::phone::Clock;

    use super::*;

    #[test]
    fn each_phone_was_switched_on_at_its_own_time() {
        const DAY: i64 = 86_400_000;
        let (here, there) = (Path::new("/one"), Path::new("/other"));
        assert_eq!(started_at(&Phone::default(), here), None);
        let phone = |name: &str| {
            let mut phone = Phone::default();
            phone.identity.device = Some(name.to_owned());
            phone
        };
        let (one, other) = (phone("one"), phone("other"));
        let now = now(&one);
        for phone in [&one, &other] {
            let running = now - started_at(phone, here).unwrap();
            assert!((3_500_000..9 * DAY + 3_700_000).contains(&running), "{running}");
            assert_eq!(started_at(phone, here), started_at(phone, there));
            // Somebody sets its clock, and the phone runs as long as before.
            let mut later = phone.clone();
            later.clock.offset_ms = Some(3_600_000);
            assert_eq!(started_at(&later, here), started_at(phone, here).map(|at| at + 3_600_000));
        }
        assert_ne!(started_at(&one, here), started_at(&other, here));
        // One without a name has a profile.
        let mut nobody = Phone::default();
        nobody.battery.percent = Some(50);
        assert_eq!(started_at(&nobody, here), started_at(&nobody, here));
        assert_ne!(started_at(&nobody, here), started_at(&nobody, there));
        let given = Phone { clock: Clock { started_at: Some(5), offset_ms: None }, ..one };
        assert_eq!(started_at(&given, here), Some(5));
    }

    #[test]
    fn a_phone_has_a_time_that_can_be() {
        let of = |offset_ms: Option<i64>, started_at: Option<u64>| Phone {
            clock: Clock { offset_ms, started_at },
            ..Phone::default()
        };
        assert!(check(&of(None, None)).is_ok() && check_start(&of(None, None)).is_ok());
        assert!(check(&of(Some(-86_400_000), None)).is_ok());
        for wrong in [i64::MIN, -10_000_000_000_000, 10_000_000_000_000, i64::MAX] {
            let failure = check(&of(Some(wrong), None)).unwrap_err();
            assert!(
                failure.message.starts_with(&format!("device.clock.offset_ms is {wrong}. It must")),
                "{}",
                failure.message
            );
        }
        let now = now(&Phone::default()) as u64;
        assert!(check_start(&of(None, Some(now - 1000))).is_ok());
        assert!(check_start(&of(Some(3_600_000), Some(now + 60_000))).is_ok());
        let failure = check_start(&of(None, Some(now + 60_000))).unwrap_err();
        assert!(failure.message.starts_with("device.clock.started_at is "), "{}", failure.message);
        assert!(check_start(&of(None, Some(u64::MAX))).is_err());
    }
}
