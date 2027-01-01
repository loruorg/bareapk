//! The SIM card. What an app may read of it is decided in `services/telephony.rs`.

use super::Part;
use crate::services::telephony;

pub(super) const SIM: Part = Part {
    works: &["sim"],
    fill: |_, session, phone| phone.sim = telephony::seen(&session.device),
    heard: telephony::tell_change,
    announce: |env, _| telephony::announce(env),
    ..Part::new("sim")
};
