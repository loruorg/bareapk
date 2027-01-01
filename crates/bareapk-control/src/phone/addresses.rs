//! Addresses of the network, which the schema cannot check, and the numbers of a SIM card that say the same.

use std::net::IpAddr;

use super::{Bluetooth, Network, NetworkKind, Phone, Sim, SimState};
use crate::{Failure, FailureKind};

/// Reads `192.168.1.23/24`. Without the length, it is that of a usual network.
pub fn read_address(text: &str) -> Option<(IpAddr, u8)> {
    let (ip, length) = text.split_once('/').map_or((text, None), |(ip, length)| (ip, Some(length)));
    let ip: IpAddr = ip.parse().ok()?;
    let (most, usual) = if ip.is_ipv4() { (32, 24) } else { (128, 64) };
    let length = length.map_or(Some(usual), |length| length.parse().ok())?;
    (length <= most).then_some((ip, length))
}

fn refuse(path: &str, text: &str, must: &str) -> Result<(), Failure> {
    let text = format!("device.{path} is \"{text}\". {must}");
    Err(Failure::new(FailureKind::InvalidRequest, text))
}

fn network(network: &Network) -> Result<(), Failure> {
    let is_ip = |text: &str| text.parse::<IpAddr>().is_ok();
    const MUST: &str = "It must be an address such as 192.168.1.1.";
    for (at, text) in network.addresses.iter().flatten().enumerate() {
        if read_address(text).is_none() {
            let must = "It must be an address such as 192.168.1.23/24.";
            return refuse(&format!("network.addresses[{at}]"), text, must);
        }
    }
    for (at, text) in network.dns.iter().flatten().enumerate() {
        if !is_ip(text) {
            return refuse(&format!("network.dns[{at}]"), text, MUST);
        }
    }
    match &network.gateway {
        Some(text) if !is_ip(text) => refuse("network.gateway", text, MUST),
        _ => Ok(()),
    }
}

fn sim(sim: &Sim, network: &Network) -> Result<(), Failure> {
    if sim.state == Some(SimState::Absent) && network.kind == Some(NetworkKind::Mobile) {
        let text = "device.network.kind is \"mobile\", and device.sim.state is \"absent\". A mobile network needs a SIM card.";
        return Err(Failure::new(FailureKind::InvalidRequest, text));
    }
    match (&sim.imsi, &sim.operator) {
        (Some(imsi), Some(operator)) if !imsi.starts_with(operator.as_str()) => {
            refuse("sim.imsi", imsi, &format!("It must begin with device.sim.operator, which is {operator}."))
        }
        _ => Ok(()),
    }
}

/// A paired device is known by its address only.
fn bluetooth(bluetooth: &Bluetooth) -> Result<(), Failure> {
    let all = bluetooth.paired.as_deref().unwrap_or_default();
    for (at, one) in all.iter().enumerate() {
        let Some(address) = &one.address else {
            let text = format!("device.bluetooth.paired[{at}] has no address. It must have one.");
            return Err(Failure::new(FailureKind::InvalidRequest, text));
        };
        let same =
            |other: &&super::Paired| other.address.as_ref().is_some_and(|a| a.eq_ignore_ascii_case(address));
        if all[..at].iter().any(|other| same(&other)) {
            return refuse(
                &format!("bluetooth.paired[{at}].address"),
                address,
                "Another paired device has it too.",
            );
        }
    }
    Ok(())
}

/// Says what is wrong in the network, the SIM card or the Bluetooth.
pub(super) fn check(phone: &Phone) -> Result<(), Failure> {
    network(&phone.network)?;
    sim(&phone.sim, &phone.network)?;
    bluetooth(&phone.bluetooth)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn refusal(json: Value) -> String {
        Phone::read(&json).unwrap_err().message
    }

    #[test]
    fn addresses_have_a_length() {
        assert_eq!(read_address("10.0.0.7/8"), Some(([10, 0, 0, 7].into(), 8)));
        assert_eq!(read_address("fe80::1").map(|(_, length)| length), Some(64));
        assert!(read_address("10.0.0.7/33").is_none() && read_address("10.0.0/8").is_none());
    }

    #[test]
    fn a_wrong_address_is_named_with_its_place() {
        let text = refusal(json!({ "network": { "addresses": ["10.0.0.7/8", "nowhere"] } }));
        assert_eq!(
            text,
            "device.network.addresses[1] is \"nowhere\". It must be an address such as 192.168.1.23/24."
        );
        let text = refusal(json!({ "network": { "gateway": "router" } }));
        assert_eq!(text, "device.network.gateway is \"router\". It must be an address such as 192.168.1.1.");
        assert!(Phone::read(&json!({ "network": { "gateway": "::1", "dns": ["192.0.2.1"] } })).is_ok());
    }

    #[test]
    fn a_paired_device_has_an_address_of_its_own() {
        let paired = |all: Value| json!({ "bluetooth": { "paired": all } });
        assert_eq!(
            refusal(paired(json!([{ "name": "Radio" }]))),
            "device.bluetooth.paired[0] has no address. It must have one."
        );
        assert_eq!(
            refusal(paired(json!([{ "address": "02:00:00:00:00:0a" }, { "address": "02:00:00:00:00:0A" }]))),
            "device.bluetooth.paired[1].address is \"02:00:00:00:00:0A\". Another paired device has it too."
        );
    }

    #[test]
    fn a_sim_card_fits_together() {
        let text = refusal(json!({ "sim": { "operator": "00101", "imsi": "002010000000001" } }));
        assert_eq!(
            text,
            "device.sim.imsi is \"002010000000001\". It must begin with device.sim.operator, which is 00101."
        );
        let text = refusal(json!({ "network": { "kind": "mobile" }, "sim": { "state": "absent" } }));
        assert!(text.ends_with("A mobile network needs a SIM card."), "{text}");
    }
}
