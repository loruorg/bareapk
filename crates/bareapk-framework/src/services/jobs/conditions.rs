//! What a job needs beside its time: the network and the battery.

use bareapk_control::phone::NetworkKind;
use bareapk_vm::{Env, Ref, Thrown};

use super::int;
use crate::phone::{battery, network};
use crate::session::Session;

/// `JobInfo.NETWORK_TYPE_*`.
const UNMETERED: i32 = 2;
const NOT_ROAMING: i32 = 3;
const CELLULAR: i32 = 4;
/// `JobParameters.STOP_REASON_CONSTRAINT_*`.
const BATTERY_NOT_LOW: i32 = 5;
const CHARGING: i32 = 6;
const CONNECTIVITY: i32 = 7;

/// What the phone does not have now and the job needs, as the reason to stop it.
pub(super) fn missing(env: &Env, session: &Session, info: Ref) -> Result<Option<i32>, Thrown> {
    let device = &session.device;
    let wants = |name: &str| env.call::<bool>(info, name, "()Z", ());
    let kind = int(env, info, "getNetworkType")?;
    let now = network::now(device, env.vm().os());
    let has_network = kind == super::NO_NETWORK
        || now != NetworkKind::None
            && match kind {
                UNMETERED => !network::is_metered(device),
                NOT_ROAMING => now != NetworkKind::Mobile || !network::is_roaming(device),
                CELLULAR => now == NetworkKind::Mobile,
                _ => true,
            };
    Ok(if !has_network {
        Some(CONNECTIVITY)
    } else if wants("isRequireCharging")? && !battery::is_charging(device) {
        Some(CHARGING)
    } else if wants("isRequireBatteryNotLow")? && battery::is_low(device) {
        Some(BATTERY_NOT_LOW)
    } else {
        None
    })
}
