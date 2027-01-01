//! The clock: the time on the wall, which can change while an app is open, and the time since somebody has switched the phone on.
//! The kernel adds both to the clocks of the computer, so everybody who asks gets the same.

use std::sync::Arc;

use bareapk_control::phone::Change;
use bareapk_control::{Failure, FailureKind, Phone};
use bareapk_os::{NANOS, PhoneClock, Time};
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

/// For the kernel, before the first program.
pub(crate) fn of_kernel_clock(phone: &Phone) -> PhoneClock {
    PhoneClock {
        offset_ms: phone.clock.offset_ms.unwrap_or_default(),
        started_at_ms: phone.clock.started_at.and_then(|at| i64::try_from(at).ok()),
    }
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
    let running = os.clock_gettime(bareapk_os::abi::CLOCK_BOOTTIME).unwrap_or_default() / MILLI;
    phone.clock.started_at.get_or_insert((os.wall_millis() - running).max(0) as u64);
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
