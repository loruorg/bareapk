//! The battery: its level, which can fall or rise with the time, and what an app hears of it.

use std::time::Instant;

use bareapk_control::Phone;
use bareapk_control::phone::{Battery, BatteryHealth, BatteryStatus, Change, Plugged};
use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::Mutex;
use serde_json::{Value, json};

use super::Part;
use crate::device::Device;
use crate::services::activity::broadcasts::{self, Options, broadcasts, put_int};
use crate::services::{alarm, jobs};
use crate::session::{Session, session};

pub(super) const BATTERY: Part = Part {
    works: &["battery"],
    fill: |_, session, phone| phone.battery = seen(&session.device),
    announce: |env, change| changed(env, change),
    ..Part::new("battery")
};

/// A phone warns from this level on, and says that all is well again from the other one on.
const LOW: u8 = 15;
const WELL: u8 = 20;

/// The level at a moment, and how fast it changes from there. With it the level of any later moment is known.
#[derive(Debug)]
pub(crate) struct Level(Mutex<Course>);

#[derive(Clone, Copy, Debug)]
struct Course {
    from: f64,
    since: Instant,
    /// Percent in an hour.
    speed: f64,
    /// What the apps have heard last.
    told: Told,
    /// Only the newest timer counts.
    turn: u64,
    is_watched: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Told {
    percent: u8,
    is_plugged: bool,
    is_charging: bool,
    is_low: bool,
    is_power_save: bool,
}

impl Level {
    pub fn new(phone: &Phone) -> Self {
        let battery = &phone.battery;
        let from = battery.percent.unwrap_or(FULL);
        let told = Told {
            percent: from,
            is_plugged: plugged(battery) != Plugged::None,
            is_charging: charges(battery, from),
            is_low: false,
            is_power_save: battery.is_power_save.unwrap_or_default(),
        };
        let told = Told { is_low: !told.is_plugged && from <= LOW, ..told };
        let course = Course {
            from: from.into(),
            since: Instant::now(),
            speed: speed(battery),
            told,
            turn: 0,
            is_watched: false,
        };
        Self(Mutex::new(course))
    }

    fn percent(&self) -> u8 {
        self.0.lock().percent(Instant::now())
    }
}

impl Course {
    fn exact(&self, now: Instant) -> f64 {
        let hours = now.saturating_duration_since(self.since).as_secs_f64() / 3600.0;
        (self.from + self.speed * hours).clamp(0.0, 100.0)
    }

    /// A phone shows whole percent. It shows each one until the next one is there, on the way down and on the way up.
    fn percent(&self, now: Instant) -> u8 {
        // The time to a level is not exact to the last digit.
        const NEAR: f64 = 1e-6;
        let exact = self.exact(now);
        let shown = if self.speed < 0.0 { (exact - NEAR).ceil() } else { (exact + NEAR).floor() };
        shown as u8
    }

    /// Milliseconds until the level shows another number. `None` when it stays.
    fn next(&self, now: Instant) -> Option<i64> {
        let (exact, shown) = (self.exact(now), f64::from(self.percent(now)));
        let way = if self.speed > 0.0 { shown + 1.0 - exact } else { exact - shown + 1.0 };
        let goes_on = self.speed > 0.0 && shown < 100.0 || self.speed < 0.0 && shown > 0.0;
        goes_on.then(|| (way / self.speed.abs() * 3_600_000.0).ceil().max(1.0) as i64)
    }
}

const FULL: u8 = 100;

fn plugged(battery: &Battery) -> Plugged {
    battery.plugged.unwrap_or(Plugged::Ac)
}

/// A phone counts a battery that is nearly full as one that is being charged, also when its level falls by one. Below that, a weak
/// charger can leave it discharging.
fn charges(battery: &Battery, percent: u8) -> bool {
    const NEARLY_FULL: u8 = 90;
    let is_filled = matches!(battery.status, None | Some(BatteryStatus::Charging | BatteryStatus::Full));
    plugged(battery) != Plugged::None && (is_filled || percent >= NEARLY_FULL)
}

fn speed(battery: &Battery) -> f64 {
    let speed = battery.drain_per_hour.unwrap_or_default();
    if plugged(battery) == Plugged::None { -speed } else { speed }
}

/// The battery with each value that an app can see. One that nobody has given and that a phone need not know is absent.
pub(crate) fn seen(device: &Device) -> Battery {
    let given = device.phone().battery.clone();
    let (percent, plugged) = (device.level.percent(), plugged(&given));
    let status = match plugged {
        Plugged::None => BatteryStatus::Discharging,
        _ if percent == FULL => BatteryStatus::Full,
        _ => BatteryStatus::Charging,
    };
    Battery {
        percent: Some(percent),
        status: given.status.or(Some(status)),
        plugged: Some(plugged),
        health: given.health.or(Some(BatteryHealth::Good)),
        temperature: given.temperature.or(Some(25.0)),
        voltage_mv: given.voltage_mv.or(Some(4200)),
        technology: given.technology.clone().or_else(|| Some("Li-ion".into())),
        is_power_save: given.is_power_save.or(Some(false)),
        ..given
    }
}

/// The change that the older action `set_battery` asks for. A phone that is plugged in stays so in its way.
pub(crate) fn simple(device: &Device, percent: u8, charging: bool) -> Value {
    let plugged = match plugged(&device.phone().battery) {
        _ if !charging => Plugged::None,
        Plugged::None => Plugged::Ac,
        other => other,
    };
    json!({ "battery": { "percent": percent.min(FULL), "status": null, "plugged": plugged } })
}

/// The level in percent, and if the phone is plugged in.
pub(crate) fn level(device: &Device) -> (u8, bool) {
    (device.level.percent(), is_plugged(device))
}

fn is_plugged(device: &Device) -> bool {
    plugged(&device.phone().battery) != Plugged::None
}

pub(crate) fn is_charging(device: &Device) -> bool {
    charges(&device.phone().battery, device.level.percent())
}

/// It is so until it has charged well again.
pub(crate) fn is_low(device: &Device) -> bool {
    device.level.0.lock().told.is_low
}

pub(crate) fn is_power_save(device: &Device) -> bool {
    device.phone().battery.is_power_save.unwrap_or_default()
}

/// `BatteryManager.BATTERY_STATUS_*`.
fn status_number(status: BatteryStatus) -> i32 {
    match status {
        BatteryStatus::Charging => 2,
        BatteryStatus::Discharging => 3,
        BatteryStatus::NotCharging => 4,
        BatteryStatus::Full => 5,
    }
}

/// `BatteryManager.BATTERY_HEALTH_*`.
fn health_number(health: BatteryHealth) -> i32 {
    match health {
        BatteryHealth::Good => 2,
        BatteryHealth::Overheat => 3,
        BatteryHealth::Dead => 4,
        BatteryHealth::OverVoltage => 5,
        BatteryHealth::Cold => 7,
    }
}

/// `BatteryManager.BATTERY_PLUGGED_*`.
fn plugged_number(plugged: Plugged) -> i32 {
    match plugged {
        Plugged::None => 0,
        Plugged::Ac => 1,
        Plugged::Usb => 2,
        Plugged::Wireless => 4,
    }
}

/// The charge that is left, in microampere hours.
fn charge(battery: &Battery) -> Option<i64> {
    let percent = i64::from(battery.percent.unwrap_or(FULL));
    battery.capacity_mah.map(|all| all as i64 * 1000 * percent / 100)
}

/// A value of `BatteryManager.getLongProperty`. `None` when the phone does not know it.
pub(crate) fn property(device: &Device, number: i32) -> Option<i64> {
    let battery = seen(device);
    match number {
        // `BATTERY_PROPERTY_CHARGE_COUNTER`, `CURRENT_NOW` and `CURRENT_AVERAGE` in millionths.
        1 => charge(&battery),
        2 | 3 => battery.current_ma.map(|current| current * 1000),
        4 => battery.percent.map(i64::from),
        // `ENERGY_COUNTER` in nanowatt hours.
        5 => Some(charge(&battery)? * i64::from(battery.voltage_mv?)),
        6 => battery.status.map(|status| status_number(status).into()),
        _ => None,
    }
}

/// The intent with the state of the battery.
pub(crate) fn intent(env: &Env) -> Result<Ref, Thrown> {
    let battery = seen(&session(env).device);
    let action = env.new_string(broadcasts::BATTERY_CHANGED)?;
    let out = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", (action,))?;
    let percent = battery.percent.unwrap_or(FULL);
    for (name, value) in [
        ("level", Some(percent.into())),
        ("scale", Some(100)),
        ("status", battery.status.map(status_number)),
        ("plugged", battery.plugged.map(plugged_number)),
        ("health", battery.health.map(health_number)),
        ("voltage", battery.voltage_mv.map(|v| v as i32)),
        // Tenths of a degree.
        ("temperature", battery.temperature.map(|t| (t * 10.0).round() as i32)),
        ("charge_counter", charge(&battery).map(|c| c as i32)),
        ("android.os.extra.CYCLE_COUNT", battery.cycles.map(|c| c as i32)),
    ] {
        if let Some(value) = value {
            put_int(env, out, name, value)?;
        }
    }
    let flag = |name: &str, value: bool| {
        let types = "(Ljava/lang/String;Z)Landroid/content/Intent;";
        env.call::<Ref>(out, "putExtra", types, (env.new_string(name)?, value)).map(drop)
    };
    flag("present", true)?;
    flag("battery_low", percent <= LOW)?;
    let name = env.new_string("technology")?;
    let value = env.new_string(battery.technology.as_deref().unwrap_or_default())?;
    let types = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
    env.call::<Ref>(out, "putExtra", types, (name, value))?;
    Ok(out)
}

/// The phone has another battery than before.
fn changed(env: &Env, change: &Change) -> Result<(), Thrown> {
    let session = session(env);
    {
        let (now, battery) = (Instant::now(), &change.phone.battery);
        let mut course = session.device.level.0.lock();
        // A change of something else does not put the level back.
        course.from = match battery.percent.or(Some(FULL)).filter(|_| change.has("battery.percent")) {
            Some(percent) => percent.into(),
            None => course.exact(now),
        };
        (course.since, course.speed) = (now, speed(battery));
        course.turn += 1;
        course.is_watched = false;
    }
    tell(env, &session)
}

/// Waits for the next level, when it changes by itself. Somebody listens.
pub(crate) fn watch(env: &Env, session: &Session) {
    let (millis, turn) = {
        let mut course = session.device.level.0.lock();
        let Some(millis) = course.next(Instant::now()).filter(|_| !course.is_watched) else { return };
        course.is_watched = true;
        (millis, course.turn)
    };
    alarm::after(env, millis, move |env| {
        let session = crate::session::session(env);
        {
            let mut course = session.device.level.0.lock();
            if course.turn != turn {
                return Ok(());
            }
            course.is_watched = false;
        }
        tell(env, &session)
    });
}

/// Tells the apps of the state of the battery, and of what has changed in it.
fn tell(env: &Env, session: &Session) -> Result<(), Thrown> {
    let (percent, is_plugged) = level(&session.device);
    let (old, new) = {
        let mut course = session.device.level.0.lock();
        let old = course.told;
        let is_low = !is_plugged && percent <= LOW || old.is_low && percent < WELL;
        let is_power_save = is_power_save(&session.device);
        let is_charging = charges(&session.device.phone().battery, percent);
        course.told = Told { percent, is_plugged, is_charging, is_low, is_power_save };
        (old, course.told)
    };
    jobs::look_again(env)?;
    // Pages hear of each level too.
    let has_pages = crate::web::phone_changed(env.vm());
    if has_pages || broadcasts::exist(env.vm()) {
        watch(env, session);
    }
    if !broadcasts::exist(env.vm()) {
        return Ok(());
    }
    let all = broadcasts(env);
    all.send(env, intent(env)?, Options::of_system())?;
    let plain = |action: &str| all.send_system(env, action, |_| Ok(()));
    if old.is_plugged != new.is_plugged {
        let word = if is_plugged { "CONNECTED" } else { "DISCONNECTED" };
        plain(&format!("android.intent.action.ACTION_POWER_{word}"))?;
    }
    if old.is_charging != new.is_charging {
        plain(if new.is_charging { "android.os.action.CHARGING" } else { "android.os.action.DISCHARGING" })?;
    }
    if old.is_low != new.is_low {
        plain(if new.is_low {
            "android.intent.action.BATTERY_LOW"
        } else {
            "android.intent.action.BATTERY_OKAY"
        })?;
    }
    if old.is_power_save != new.is_power_save {
        plain("android.os.action.POWER_SAVE_MODE_CHANGED")?;
    }
    if session.options.system_bars && (old.percent, old.is_plugged) != (percent, is_plugged) {
        crate::screen::of(env.vm()).show(session);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn course(from: f64, speed: f64) -> Course {
        let told =
            Told { percent: 0, is_plugged: false, is_charging: false, is_low: false, is_power_save: false };
        Course { from, since: Instant::now(), speed, told, turn: 0, is_watched: false }
    }

    #[test]
    fn the_level_falls_with_the_time() {
        let course = course(80.0, -12.0);
        let at = |minutes: u64| course.since + Duration::from_secs(60 * minutes);
        assert_eq!([0, 4, 5, 6, 60, 600].map(|m| course.percent(at(m))), [80, 80, 79, 79, 68, 0]);
        // Five minutes for each percent.
        let to = |m| course.next(at(m)).map(|millis| at(m) + Duration::from_millis(millis as u64));
        let mut now = at(0);
        for percent in (70..80).rev() {
            now += Duration::from_millis(course.next(now).unwrap() as u64);
            assert_eq!(course.percent(now), percent);
        }
        assert!(to(400).is_none());
    }

    #[test]
    fn a_plugged_battery_fills() {
        let course = course(98.5, 30.0);
        let wait = Duration::from_millis(course.next(course.since).unwrap() as u64);
        assert_eq!(wait.as_secs(), 60);
        assert_eq!((course.percent(course.since), course.percent(course.since + wait)), (98, 99));
        let end = course.since + Duration::from_secs(3600);
        assert_eq!((course.percent(end), course.next(end)), (100, None));
    }

    #[test]
    fn a_weak_charger_does_not_charge() {
        let with = |plugged, status| Battery { plugged: Some(plugged), status, ..Battery::default() };
        let usb = |status| with(Plugged::Usb, Some(status));
        assert!(charges(&with(Plugged::Ac, None), 40) && charges(&usb(BatteryStatus::Charging), 40));
        assert!(
            !charges(&usb(BatteryStatus::Discharging), 40) && !charges(&usb(BatteryStatus::NotCharging), 80)
        );
        assert!(charges(&usb(BatteryStatus::NotCharging), 90) && charges(&usb(BatteryStatus::Full), 100));
        assert!(!charges(&with(Plugged::None, Some(BatteryStatus::Full)), 100));
    }

    #[test]
    fn a_level_without_a_drain_stays() {
        let course = course(50.0, 0.0);
        let later = course.since + Duration::from_secs(1 << 20);
        assert_eq!((course.percent(later), course.next(later)), (50, None));
    }
}
