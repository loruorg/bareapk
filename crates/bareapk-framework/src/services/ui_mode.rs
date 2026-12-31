//! `IUiModeManager`: day and night, the mode for cars, who shows its screen in a car, and the contrast.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use bareapk_control::Theme;
use bareapk_vm::{Env, Global, Ref, Thrown, Vm};
use parking_lot::Mutex;

use super::activity::broadcasts::broadcasts;
use super::provider::settings;
use super::{Context, alarm};
use crate::java;
use crate::session::Session;

/// `UiModeManager.MODE_NIGHT_*`.
const AUTO: i32 = 0;
const DAY: i32 = 1;
const NIGHT: i32 = 2;
const CUSTOM: i32 = 3;
/// `UiModeManager.MODE_NIGHT_CUSTOM_TYPE_*`.
const UNKNOWN: i32 = -1;
const SCHEDULE: i32 = 0;
const BEDTIME: i32 = 1;
/// `Configuration.UI_MODE_TYPE_NORMAL` and `UI_MODE_TYPE_CAR`.
const NORMAL: i32 = 1;
const CAR: i32 = 3;
/// `UiModeManager.PROJECTION_TYPE_AUTOMOTIVE`.
const AUTOMOTIVE: i32 = 1;

/// The names of the secure settings that keep the choice.
const MODE: &str = "ui_night_mode";
const KIND: &str = "ui_night_mode_custom_type";
const START: &str = "dark_theme_custom_start_time";
const END: &str = "dark_theme_custom_end_time";
pub(super) const CONTRAST: &str = "contrast_level";
/// From 22:00 to 6:00, in milliseconds of the day.
const USUAL_START: i64 = 22 * HOUR;
const USUAL_END: i64 = 6 * HOUR;
const HOUR: i64 = 3_600_000;

const MODIFY: &str = "android.permission.MODIFY_DAY_NIGHT_MODE";
const READ_PROJECTION: &str = "android.permission.READ_PROJECTION_STATE";

/// The file with the theme that the app has chosen for itself.
pub(crate) fn theme_file(profile: &Path) -> PathBuf {
    profile.join("theme.txt")
}

/// The theme that the app has chosen for itself, now or in an earlier session.
pub(crate) fn kept_theme(profile: &Path) -> Option<Theme> {
    match std::fs::read_to_string(theme_file(profile)).unwrap_or_default().trim() {
        "light" => Some(Theme::Light),
        "dark" => Some(Theme::Dark),
        _ => None,
    }
}

fn keep_theme(profile: &Path, theme: Option<Theme>) {
    let file = theme_file(profile);
    // A profile that cannot be written loses this only at its next start.
    let _ = match theme {
        Some(Theme::Light) => std::fs::write(file, "light"),
        Some(Theme::Dark) => std::fs::write(file, "dark"),
        None => std::fs::remove_file(file),
    };
}

/// How day and night are chosen.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Choice {
    mode: i32,
    /// `UNKNOWN` for all modes but the custom one.
    kind: i32,
}

/// The device is in a car.
struct Car {
    /// The theme from before, which comes back.
    theme: Theme,
    /// What is chosen meanwhile is forgotten after it.
    choice: Choice,
}

pub(super) struct UiMode {
    session: Arc<Session>,
    car: Mutex<Option<Car>>,
    /// What the sleeping time of the person asked for last.
    bedtime: AtomicBool,
    projects: AtomicBool,
    /// `IOnProjectionStateChangedListener`s with the kinds that they want.
    projection_listeners: Mutex<Vec<(Arc<Global>, i32)>>,
    /// `IUiModeManagerCallback`s.
    contrast_listeners: Mutex<Vec<Arc<Global>>>,
}

#[derive(Default)]
struct Slot(OnceLock<Arc<UiMode>>);

fn ui_mode(env: &Env) -> Arc<UiMode> {
    let make = || {
        Arc::new(UiMode {
            session: crate::session::session(env),
            car: Mutex::default(),
            bedtime: AtomicBool::new(false),
            projects: AtomicBool::new(false),
            projection_listeners: Mutex::default(),
            contrast_listeners: Mutex::default(),
        })
    };
    env.vm().extension::<Slot>().0.get_or_init(make).clone()
}

fn setting(vm: &Arc<Vm>, name: &str) -> Option<f64> {
    settings::of(vm)?.get("secure", name)?.trim().parse().ok().filter(|n: &f64| n.is_finite())
}

/// If a time of the day lies in a span that can go over midnight.
fn is_between(now: i64, start: i64, end: i64) -> bool {
    if start <= end { (start..end).contains(&now) } else { now >= start || now < end }
}

fn throw_security<T>(env: &Env, text: &str) -> Result<T, Thrown> {
    Err(env.throw("java/lang/SecurityException", text))
}

impl UiMode {
    fn put(&self, env: &Env, name: &str, value: &str) -> Result<(), Thrown> {
        if let Some(settings) = settings::of(env.vm()) {
            settings.set("secure", name, Some(value));
        }
        settings::changed(env, "secure", name)
    }

    fn choice(&self, env: &Env) -> Choice {
        if let Some(car) = &*self.car.lock() {
            return car.choice;
        }
        let of = |name: &str| setting(env.vm(), name).map(|n| n as i32);
        match of(MODE) {
            Some(CUSTOM) => Choice { mode: CUSTOM, kind: of(KIND).unwrap_or(SCHEDULE) },
            Some(AUTO) => Choice { mode: AUTO, kind: UNKNOWN },
            // The person at the computer can change the theme, too.
            _ => Choice { mode: if self.is_dark() { NIGHT } else { DAY }, kind: UNKNOWN },
        }
    }

    fn is_dark(&self) -> bool {
        self.session.device.state().theme == Theme::Dark
    }

    fn may_change(&self) -> bool {
        self.session.may(MODIFY)
    }

    fn choose(&self, env: &Env, new: Choice) -> Result<(), Thrown> {
        let is_known = match new.mode {
            AUTO | DAY | NIGHT => true,
            CUSTOM => [SCHEDULE, BEDTIME].contains(&new.kind),
            _ => false,
        };
        if !is_known {
            return Err(env.throw_argument(&format!("Unknown mode: {}", new.mode)));
        }
        let is_in_car = self.car.lock().as_mut().map(|car| car.choice = new).is_some();
        if !is_in_car {
            self.put(env, MODE, &new.mode.to_string())?;
            self.put(env, KIND, &new.kind.to_string())?;
        }
        self.follow(env, new)
    }

    /// Gives the device the theme that a choice wants now.
    fn follow(&self, env: &Env, choice: Choice) -> Result<(), Thrown> {
        let dark = match choice.mode {
            DAY => false,
            NIGHT => true,
            CUSTOM if choice.kind == BEDTIME => self.bedtime.load(Relaxed),
            CUSTOM => self.follow_plan(env)?,
            // The device does not know when the sun rises, so the theme stays.
            _ => return Ok(()),
        };
        self.set_dark(env, dark)
    }

    fn set_dark(&self, env: &Env, dark: bool) -> Result<(), Thrown> {
        let theme = if dark { Theme::Dark } else { Theme::Light };
        super::activity::stack(env).change_device(env, |state| state.theme = theme)
    }

    fn time(&self, env: &Env, name: &str, usual: i64) -> i64 {
        setting(env.vm(), name).map_or(usual, |n| n as i64)
    }

    /// If it is night after the plan, and comes back when that changes.
    fn follow_plan(&self, env: &Env) -> Result<bool, Thrown> {
        const DAY_LENGTH: i64 = 24 * HOUR;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_millis() as i64);
        let zone: Ref =
            env.call_static("java/util/TimeZone", "getDefault", "()Ljava/util/TimeZone;", ())?;
        let now = (now + i64::from(env.call::<i32>(zone, "getOffset", "(J)I", (now,))?)).rem_euclid(DAY_LENGTH);
        let (start, end) = (self.time(env, START, USUAL_START), self.time(env, END, USUAL_END));
        let left = [start, end].map(|at| (at - now - 1).rem_euclid(DAY_LENGTH) + 1);
        alarm::after(env, left[0].min(left[1]), |env| {
            ui_mode(env).plan_changed(env)
        });
        Ok(is_between(now, start, end))
    }

    /// A time of the plan is there, or another one. It counts only while the plan is the choice.
    fn plan_changed(&self, env: &Env) -> Result<(), Thrown> {
        const PLAN: Choice = Choice { mode: CUSTOM, kind: SCHEDULE };
        if self.choice(env) == PLAN { self.follow(env, PLAN) } else { Ok(()) }
    }

    /// The sleeping time begins or ends. False when the device does not follow it.
    fn activate(&self, env: &Env, kind: i32, on: bool) -> Result<bool, Thrown> {
        if !self.may_change() {
            return Ok(false);
        }
        if kind == BEDTIME {
            self.bedtime.store(on, Relaxed);
        }
        if self.choice(env).kind != kind {
            return Ok(false);
        }
        self.set_dark(env, on).map(|()| true)
    }

    fn set_time(&self, env: &Env, name: &str, micros: i64) -> Result<(), Thrown> {
        self.put(env, name, &(micros / 1000).to_string())?;
        self.plan_changed(env)
    }

    fn set_car(&self, env: &Env, on: bool) -> Result<(), Thrown> {
        let now = Car { theme: self.session.device.state().theme, choice: self.choice(env) };
        let theme = {
            let mut car = self.car.lock();
            if car.is_some() == on {
                return Ok(());
            }
            let theme = car.as_ref().map_or(now.theme, |before| before.theme);
            *car = on.then_some(now);
            theme
        };
        super::activity::stack(env)
            .change_device(env, |state| (state.theme, state.in_car) = (theme, on))?;
        let action = if on { "ENTER_CAR_MODE" } else { "EXIT_CAR_MODE" };
        broadcasts(env).send_system(env, &format!("android.app.action.{action}"), |_| Ok(()))
    }

    fn enable_car(&self, env: &Env, _flags: i32, priority: i32) -> Result<(), Thrown> {
        const PRIORITIZED: &str = "android.permission.ENTER_CAR_MODE_PRIORITIZED";
        if priority != 0 && !self.session.may(PRIORITIZED) {
            let text = "Enabling car mode with a priority requires permission ENTER_CAR_MODE_PRIORITIZED";
            return throw_security(env, text);
        }
        self.set_car(env, true)
    }

    fn check_projection(&self, env: &Env, kind: i32) -> Result<(), Thrown> {
        const TOGGLE: &str = "android.permission.TOGGLE_AUTOMOTIVE_PROJECTION";
        if kind.count_ones() != 1 {
            return Err(env.throw_argument("Must specify exactly one projection type."));
        }
        if kind & AUTOMOTIVE != 0 && !self.session.may(TOGGLE) {
            return throw_security(env, &format!("toggleProjection: this needs {TOGGLE}"));
        }
        Ok(())
    }

    fn check_reader(&self, env: &Env, what: &str) -> Result<(), Thrown> {
        if self.session.may(READ_PROJECTION) {
            return Ok(());
        }
        throw_security(env, &format!("{what}: this needs {READ_PROJECTION}"))
    }

    /// Gives whether that changed something.
    fn set_projection(&self, env: &Env, kind: i32, on: bool) -> Result<bool, Thrown> {
        self.check_projection(env, kind)?;
        if self.projects.swap(on, Relaxed) == on {
            return Ok(false);
        }
        let all = self.projection_listeners.lock().clone();
        for (listener, _) in all.iter().filter(|(_, wanted)| wanted & kind != 0) {
            self.tell_projection(env, listener.get(env))?;
        }
        Ok(true)
    }

    fn projection(&self) -> i32 {
        if self.projects.load(Relaxed) { AUTOMOTIVE } else { 0 }
    }

    /// The packages that show their screen in a car.
    fn projecting(&self, env: &Env, kinds: i32) -> Result<Ref, Thrown> {
        let own = (self.projection() & kinds != 0).then(|| self.session.app.package());
        java::list(env, own, |name| env.new_string(name))
    }

    fn tell_projection(&self, env: &Env, listener: Ref) -> Result<(), Thrown> {
        let all = self.projecting(env, -1)?;
        env.call(listener, "onProjectionStateChanged", "(ILjava/util/List;)V", (self.projection(), all))
    }

    fn listen_projection(&self, env: &Env, listener: Ref, kinds: i32) -> Result<(), Thrown> {
        self.check_reader(env, "addOnProjectionStateChangedListener")?;
        self.projection_listeners.lock().push((Arc::new(env.global(listener)), kinds));
        if self.projection() & kinds != 0 { self.tell_projection(env, listener) } else { Ok(()) }
    }

    fn forget_projection(&self, env: &Env, listener: Ref) -> Result<(), Thrown> {
        self.check_reader(env, "removeOnProjectionStateChangedListener")?;
        self.projection_listeners.lock().retain(|(own, _)| own.get(env) != listener);
        Ok(())
    }

    /// The app chooses a theme for itself. 1 and 2 are light and dark. Any other number takes its wish back.
    fn set_own(&self, env: &Env, mode: i32) -> Result<(), Thrown> {
        let wish = match mode {
            DAY => Some(Theme::Light),
            NIGHT => Some(Theme::Dark),
            _ => None,
        };
        if wish != self.session.device.state().app_theme {
            keep_theme(&self.session.options.profile, wish);
        }
        super::activity::stack(env).change_device(env, |state| state.app_theme = wish)
    }
}

fn contrast(vm: &Arc<Vm>) -> f32 {
    setting(vm, CONTRAST).unwrap_or(0.0) as f32
}

/// The person has chosen another contrast in the settings.
pub(super) fn contrast_changed(env: &Env) -> Result<(), Thrown> {
    let all = ui_mode(env).contrast_listeners.lock().clone();
    let now = contrast(env.vm());
    all.iter().try_for_each(|l| env.call(l.get(env), "notifyContrastChanged", "(F)V", (now,)))
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type U = Arc<UiMode>;
    fn custom(u: &U, env: &Env, kind: i32) -> Result<(), Thrown> {
        if !u.may_change() {
            return throw_security(env, "setNightModeCustomType requires MODIFY_DAY_NIGHT_MODE permission");
        }
        u.choose(env, Choice { mode: CUSTOM, kind })
    }
    fn kind(u: &U, env: &Env) -> Result<i32, Thrown> {
        if !u.may_change() {
            return throw_security(env, "getNightModeCustomType requires MODIFY_DAY_NIGHT_MODE permission");
        }
        Ok(u.choice(env).kind)
    }
    context
        .service(ui_mode(env))
        .method("getCurrentModeType", |u: &U, _: &Env| if u.car.lock().is_some() { CAR } else { NORMAL })
        .method("isUiModeLocked", |_: &U, _: &Env| false)
        .method("isNightModeLocked", |_: &U, _: &Env| false)
        .method("getNightMode", |u: &U, env: &Env| u.choice(env).mode)
        .method("setNightMode", |u: &U, env: &Env, mode: i32| {
            u.choose(env, Choice { mode, kind: if mode == CUSTOM { SCHEDULE } else { UNKNOWN } })
        })
        .method("getNightModeCustomType", kind)
        .method("setNightModeCustomType", custom)
        .method("setNightModeActivated", |u: &U, env: &Env, on: bool| u.activate(env, u.choice(env).kind, on))
        .method("setNightModeActivatedForCustomMode", |u: &U, env: &Env, kind: i32, on: bool| {
            u.activate(env, kind, on)
        })
        // In microseconds.
        .method("getCustomNightModeStart", |u: &U, env: &Env| u.time(env, START, USUAL_START) * 1000)
        .method("getCustomNightModeEnd", |u: &U, env: &Env| u.time(env, END, USUAL_END) * 1000)
        .method("setCustomNightModeStart", |u: &U, env: &Env, time: i64| u.set_time(env, START, time))
        .method("setCustomNightModeEnd", |u: &U, env: &Env, time: i64| u.set_time(env, END, time))
        .method("setApplicationNightMode", |u: &U, env: &Env, mode: i32| u.set_own(env, mode))
        .method("enableCarMode", |u: &U, env: &Env, flags: i32, priority: i32| {
            u.enable_car(env, flags, priority)
        })
        .method("disableCarMode", |u: &U, env: &Env| u.set_car(env, false))
        .method("disableCarModeByCallingPackage", |u: &U, env: &Env| u.set_car(env, false))
        .method("requestProjection", |u: &U, env: &Env, _token: Ref, kind: i32| {
            u.set_projection(env, kind, true).map(|_| true)
        })
        .method("releaseProjection", |u: &U, env: &Env, kind: i32| u.set_projection(env, kind, false))
        .method("getActiveProjectionTypes", |u: &U, env: &Env| {
            u.check_reader(env, "getActiveProjectionTypes").map(|()| u.projection())
        })
        .method("getProjectingPackages", |u: &U, env: &Env, kinds: i32| {
            u.check_reader(env, "getProjectingPackages")?;
            u.projecting(env, kinds)
        })
        .method("addOnProjectionStateChangedListener", |u: &U, env: &Env, listener: Ref, kinds: i32| {
            u.listen_projection(env, listener, kinds)
        })
        .method("removeOnProjectionStateChangedListener", |u: &U, env: &Env, listener: Ref| {
            u.forget_projection(env, listener)
        })
        .method("getContrast", |_: &U, env: &Env| contrast(env.vm()))
        .method("addCallback", |u: &U, env: &Env, callback: Ref| {
            u.contrast_listeners.lock().push(Arc::new(env.global(callback)));
        })
        .build(env)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_night_can_go_over_midnight() {
        let night = |hour: i64| is_between(hour * HOUR, USUAL_START, USUAL_END);
        assert_eq!([21, 22, 23, 0, 5, 6, 12].map(night), [false, true, true, true, true, false, false]);
        assert!(is_between(2 * HOUR, HOUR, 3 * HOUR) && !is_between(3 * HOUR, HOUR, 3 * HOUR));
    }
}
