//! The screen goes off and on: with the power key, or because an app locks the device or wakes it.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use bareapk_vm::{Env, Ref, Thrown, Vm};

use super::broadcasts::broadcasts;
use super::stack;
use crate::services::display;

/// `Intent.FLAG_RECEIVER_REGISTERED_ONLY` and `FLAG_RECEIVER_FOREGROUND`.
const ONLY_REGISTERED: i32 = 0x5000_0000;

/// If the screen is off.
#[derive(Default)]
struct Asleep(AtomicBool);

pub(crate) fn is_asleep(vm: &Vm) -> bool {
    vm.extension::<Asleep>().0.load(Relaxed)
}

fn tell(env: &Env, action: &str, flags: i32) -> Result<(), Thrown> {
    broadcasts(env).send_system(env, action, |intent| {
        env.call::<Ref>(intent, "addFlags", "(I)Landroid/content/Intent;", (flags,)).map(drop)
    })
}

/// Turns the screen off. The activities of the app stop.
pub(crate) fn sleep(env: &Env) -> Result<(), Thrown> {
    if env.vm().extension::<Asleep>().0.swap(true, Relaxed) {
        return Ok(());
    }
    display::changed(env)?;
    stack(env).set_seen(env, false)?;
    tell(env, "android.intent.action.SCREEN_OFF", ONLY_REGISTERED)
}

/// Turns the screen on. The device has no lock, so a person who does it is also there.
pub(crate) fn wake(env: &Env, by_person: bool) -> Result<(), Thrown> {
    if !env.vm().extension::<Asleep>().0.swap(false, Relaxed) {
        return Ok(());
    }
    display::changed(env)?;
    stack(env).set_seen(env, true)?;
    tell(env, "android.intent.action.SCREEN_ON", ONLY_REGISTERED)?;
    if by_person { tell(env, "android.intent.action.USER_PRESENT", 0) } else { Ok(()) }
}

/// The power key.
pub(crate) fn press(env: &Env) -> Result<(), Thrown> {
    if is_asleep(env.vm()) { wake(env, true) } else { sleep(env) }
}
