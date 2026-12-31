//! Addresses as text, in the forms that a phone reads and writes.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::Os;

/// Four decimal numbers. Zeros in front do not make them octal.
fn read_v4(text: &str) -> Option<Ipv4Addr> {
    let mut octets = [0; 4];
    let mut parts = text.split('.');
    for octet in &mut octets {
        let part = parts.next().filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))?;
        let digits = part.trim_start_matches('0');
        *octet = if digits.is_empty() { 0 } else { digits.parse().ok()? };
    }
    parts.next().is_none().then(|| octets.into())
}

/// Reads an address without a scope.
pub fn read_ip(text: &str) -> Option<IpAddr> {
    let Some((before, last)) = text.rsplit_once(':') else {
        return read_v4(text).map(IpAddr::from);
    };
    if !last.contains('.') {
        return text.parse::<Ipv6Addr>().ok().map(IpAddr::from);
    }
    let last = read_v4(last)?;
    format!("{before}:{last}").parse::<Ipv6Addr>().ok().map(IpAddr::from)
}

/// The text of an address. An IPv4 address inside of an IPv6 address keeps its form.
pub fn write_ip(ip: IpAddr) -> String {
    match ip {
        IpAddr::V6(v6) => match v6.octets() {
            [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, a, b, c, d] if (a, b) != (0, 0) => {
                format!("::{a}.{b}.{c}.{d}")
            }
            _ => v6.to_string(),
        },
        IpAddr::V4(v4) => v4.to_string(),
    }
}

impl Os {
    /// Reads an address that can have a scope: `fe80::1%4` or `fe80::1%wlan0`.
    pub fn numeric_address(&self, text: &str) -> Option<(IpAddr, u32)> {
        let Some((address, scope)) = text.split_once('%') else {
            return read_ip(text).map(|ip| (ip, 0));
        };
        let Some(IpAddr::V6(ip)) = read_ip(address) else { return None };
        // Only these addresses belong to one interface.
        let link = ip.is_unicast_link_local() || ip.octets()[0] == 0xff && ip.octets()[1] & 0xf == 2;
        let named = self.interfaces().into_iter().find(|i| link && i.name == scope).map(|i| i.index);
        let digits = !scope.is_empty() && scope.bytes().all(|b| b.is_ascii_digit());
        named.or_else(|| scope.parse().ok().filter(|_| digits)).map(|scope| (ip.into(), scope))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_as_a_phone_reads_them() {
        let read = |text: &str| read_ip(text).map(write_ip);
        let same =
            ["1.2.3.4", "2001:4860:800d::68", "::1", "::", "::1.2.3.4", "::ffff:1.2.3.4", "1::2:0:0:1"];
        for text in same {
            assert_eq!(read(text).as_deref(), Some(text));
        }
        assert_eq!(read("0177.00.00.01").as_deref(), Some("177.0.0.1"));
        assert_eq!(read("::ffff:127.0.00.001").as_deref(), Some("::ffff:127.0.0.1"));
        assert_eq!(read("::9abc:5678").as_deref(), Some("::154.188.86.120"));
        for text in [
            "",
            "1.2.3",
            "1.2.3.256",
            "1.2.3.4.5",
            "1.2..4",
            "+1.2.3.4",
            "0x1.2.3.4",
            "::1%4",
            ":1",
            "::1.2.3",
        ] {
            assert_eq!(read(text), None, "{text}");
        }
    }
}
