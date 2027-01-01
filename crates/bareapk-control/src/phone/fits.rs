//! Values of the network and of the SIM card that the schema cannot check: addresses, check digits, and two fields that say the
//! same.

use std::net::IpAddr;

use super::{Network, Phone, Sim};
use crate::{Failure, FailureKind};

/// Reads `192.168.1.23/24`. Without the length, it is that of a usual network.
pub fn read_address(text: &str) -> Option<(IpAddr, u8)> {
    let (ip, length) = text.split_once('/').map_or((text, None), |(ip, length)| (ip, Some(length)));
    let ip: IpAddr = ip.parse().ok()?;
    let (most, usual) = if ip.is_ipv4() { (32, 24) } else { (128, 64) };
    let length = length.map_or(Some(usual), |length| length.parse().ok())?;
    (length <= most).then_some((ip, length))
}

/// The last digit of an IMEI, from the 14 before it.
fn check_digit(digits: &str) -> u32 {
    let sum: u32 = digits
        .chars()
        .filter_map(|digit| digit.to_digit(10))
        .enumerate()
        // Every second digit counts twice, and then its own digits are added.
        .map(|(at, digit)| if at % 2 == 1 { digit * 2 / 10 + digit * 2 % 10 } else { digit })
        .sum();
    (10 - sum % 10) % 10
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

fn sim(sim: &Sim) -> Result<(), Failure> {
    for (at, imei) in sim.imei.iter().flatten().enumerate() {
        let last = check_digit(&imei[..14]);
        if !imei.ends_with(&last.to_string()) {
            return refuse(&format!("sim.imei[{at}]"), imei, &format!("Its last digit must be {last}."));
        }
    }
    match (&sim.imsi, &sim.operator) {
        (Some(imsi), Some(operator)) if !imsi.starts_with(operator.as_str()) => {
            refuse("sim.imsi", imsi, &format!("It must begin with device.sim.operator, which is {operator}."))
        }
        _ => Ok(()),
    }
}

/// Says what is wrong in the network or the SIM card.
pub(super) fn check(phone: &Phone) -> Result<(), Failure> {
    network(&phone.network)?;
    sim(&phone.sim)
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
    fn a_sim_card_fits_together() {
        // The example in the standard.
        assert_eq!(check_digit("49015420323751"), 8);
        assert!(Phone::read(&json!({ "sim": { "imei": ["490154203237518"] } })).is_ok());
        let text = refusal(json!({ "sim": { "imei": ["490154203237518", "490154203237519"] } }));
        assert_eq!(text, "device.sim.imei[1] is \"490154203237519\". Its last digit must be 8.");
        let text = refusal(json!({ "sim": { "operator": "00101", "imsi": "002010000000001" } }));
        assert_eq!(
            text,
            "device.sim.imsi is \"002010000000001\". It must begin with device.sim.operator, which is 00101."
        );
    }
}
