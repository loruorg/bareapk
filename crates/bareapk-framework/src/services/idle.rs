//! The sleep of a device that nobody uses. This one never falls asleep by itself, but a tester can ask for it with
//! `cmd deviceidle force-idle`, to see what an app does with it.

use std::sync::atomic::{AtomicBool, Ordering};

use bareapk_vm::{Env, Thrown, Vm};

use super::activity::broadcasts::broadcasts;
use super::{alarm, power};

#[derive(Default)]
struct Idle(AtomicBool);

pub(crate) fn is_idle(vm: &Vm) -> bool {
    vm.extension::<Idle>().0.load(Ordering::Relaxed)
}

fn set(env: &Env, on: bool) -> Result<(), Thrown> {
    if env.vm().extension::<Idle>().0.swap(on, Ordering::Relaxed) == on {
        return Ok(());
    }
    broadcasts(env).send_system(env, "android.os.action.DEVICE_IDLE_MODE_CHANGED", |_| Ok(()))?;
    // Alarms wait while the device sleeps.
    alarm::look_again(env);
    Ok(())
}

/// `cmd deviceidle` with these words.
pub(crate) fn command(env: &Env, words: &[String]) -> Result<String, Thrown> {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let state = |on: bool| if on { "IDLE" } else { "ACTIVE" };
    Ok(match words[..] {
        ["force-idle"] | ["force-idle", "deep"] => {
            set(env, true)?;
            "Now forced in to deep idle mode\n".into()
        }
        ["force-idle", "light"] => "Now forced in to light idle mode\n".into(),
        ["unforce" | "motion" | "force-active", ..] => {
            set(env, false)?;
            "Light state: ACTIVE, deep state: ACTIVE\n".into()
        }
        ["step", ..] => {
            set(env, true)?;
            "Stepped to deep: IDLE\n".into()
        }
        ["enabled", ..] => "1\n".into(),
        ["get", "deep"] => format!("{}\n", state(is_idle(env.vm()))),
        ["get", "light"] => "ACTIVE\n".into(),
        ["get", "force"] => format!("{}\n", is_idle(env.vm())),
        ["get", "screen" | "charging" | "network"] => "true\n".into(),
        ["whitelist"] => String::new(),
        ["whitelist", change] => {
            let (sign, package) = change.split_at_checked(1).unwrap_or_default();
            match sign {
                "+" | "-" => {
                    power::set_unlimited(env, package, sign == "+");
                    let what = if sign == "+" { "Added" } else { "Removed" };
                    format!("{what}: {package}\n")
                }
                "=" => format!("{}\n", power::is_unlimited(env, package)),
                _ => format!("Package must be prefixed with +, -, or =: {change}\n"),
            }
        }
        // The others are about limits that the device does not have.
        _ => String::new(),
    })
}
