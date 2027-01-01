//! `PowerProfile`, which apps about hardware ask for the size of the battery.

use bareapk_vm::{Env, Ref, Registry, Thrown};

use crate::session;

/// The platform has the battery of an example among the numbers of its power profile. A phone that says how large its battery is has
/// that one.
fn average_power(env: &Env, this: Ref, kind: Ref) -> Result<f64, Thrown> {
    const CAPACITY: &str = "battery.capacity";
    let of_phone = session::of(env.vm()).and_then(|session| session.device.phone().battery.capacity_mah);
    if let Some(all) = of_phone
        && !kind.is_null()
        && env.string(kind)? == CAPACITY
    {
        return Ok(all as f64);
    }
    env.call(this, "getAveragePowerOrDefault", "(Ljava/lang/String;D)D", (kind, 0.0f64))
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("com/android/internal/os/PowerProfile").replace(
        "getAveragePower",
        "(Ljava/lang/String;)D",
        average_power,
    );
}
